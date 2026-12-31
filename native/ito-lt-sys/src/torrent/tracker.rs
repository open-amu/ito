//! Managed sessions have no built-in tracker client. A bounded transport
//! policy and explicit authorization for each listener or peer are mandatory.

use super::{NativeError, Torrent, TorrentSession, TorrentSlot, Transport};
use core::net::{Ipv6Addr, SocketAddr};

/// An exact listener. Zero addresses and fallback ports are rejected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListenerPolicy {
    /// Primary IPv4 or IPv6 listener and common TCP/UDP port.
    pub endpoint: SocketAddr,
    /// Both addresses must be assigned to this interface.
    pub interface: core::num::NonZeroU32,
    /// Only an IPv4 primary can also request an IPv6 listener.
    pub additional_ipv6: Option<Ipv6Addr>,
    /// Private subnet of endpoint, excluding self, network and broadcast.
    pub prefix: Option<u8>,
    /// Whether to accept and originate uTP.
    pub utp: bool,
    /// Whether to initiate TCP connections.
    pub outbound_tcp: bool,
}

impl ListenerPolicy {
    /// IPv6 socket required by this policy, including IPv6-only operation.
    pub fn ipv6(self) -> Option<Ipv6Addr> {
        match self.endpoint {
            SocketAddr::V4(_) => self.additional_ipv6,
            SocketAddr::V6(address) => Some(*address.ip()),
        }
    }
}

/// Additional dimensions of the physical connection count.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TransferCounts {
    /// All inbound connections.
    pub inbound: u32,
    /// uTP connections from a peer.
    pub utp_in: u32,
    /// uTP connections to admitted peers.
    pub utp_out: u32,
    /// All IPv6 connections.
    pub ipv6: u32,
    /// All private connections.
    pub local: u32,
    /// Outgoing connections to peers found by multicast.
    pub multicast: u32,
}

/// Host-approved tracker protocols. No bit grants a dial by itself.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackerPolicy {
    /// Permit peers supplied by an HTTP tracker.
    pub http: bool,
    /// Permit peers supplied by a UDP tracker.
    pub udp: bool,
    /// Permit peers from an authenticated HTTPS tracker.
    pub https: bool,
    /// Admit public peers from the separate discovery session.
    pub dht: bool,
    /// Admit public peers suggested by an authenticated connection.
    pub pex: bool,
    /// Local peers may be introduced only within the bound private subnet.
    pub multicast: bool,
    /// Allow direct TCP to IPv6 peers without a listener. A listener fixes its own families.
    pub outbound_ipv6: bool,
    /// Absent unless a specific listener was granted.
    pub listener: Option<ListenerPolicy>,
    /// Explicit loopback SOCKS5 first hop. None means direct.
    pub proxy_port: Option<core::num::NonZeroU16>,
}

/// Evidence for every endpoint in a single batch.
#[derive(Clone, Copy)]
pub enum PeerOrigin {
    /// An authorized HTTP announce.
    Http,
    /// An authorized UDP announce.
    Udp,
    /// An authenticated HTTPS announce.
    Https,
    /// A public DHT result.
    Dht,
    /// A peer exchange from a previously admitted peer.
    Pex,
    /// A validated local discovery announcement.
    Multicast,
}

/// Count each physical connection once, including pending connects.
pub struct TrackerRoute {
    /// Actual outgoing TCP and bandwidth settings.
    pub transport: Transport,
    /// Protocols admitted to the native roster.
    pub policy: TrackerPolicy,
    /// Outgoing connections from HTTP announcements.
    pub http: u32,
    /// Outgoing connections from UDP announcements.
    pub udp: u32,
    /// Outgoing connections from HTTPS announcements.
    pub https: u32,
    /// Sockets attributed to a DHT lookup.
    pub dht: u32,
    /// Sockets attributed to peer exchange.
    pub pex: u32,
    /// Listener and transport dimensions.
    pub counts: TransferCounts,
}

/// Local wire identity and payload counters, never a diagnostic string.
#[repr(C)]
#[derive(Default)]
pub struct TrackerIdentity {
    /// Cumulative downloads in this session.
    pub downloaded: u64,
    /// Cumulative uploads in this session.
    pub uploaded: u64,
    /// Torrent bytes remaining, including unselected files.
    pub left: u64,
    /// Wire topic. The v1 hash for v1 and hybrid, the first 20 bytes of the v2 hash otherwise.
    pub info_hash: [u8; 20],
    /// Session fingerprint shared with every peer handshake.
    pub peer_id: [u8; 20],
    /// Stable random tracker key within this session.
    pub key: u32,
    pub(crate) reserved: u32,
}

/// A roster is bounded across all batches for a single policy.
#[derive(PartialEq, Eq)]
pub enum PeerAdmission {
    /// The batch was processed. Live connections are protected, so the
    /// retained subset may be smaller. This does not prove a connection.
    Accepted,
    /// No slot could be reclaimed. Keep the current grant and wait for
    /// the next scheduled discovery.
    Full,
}

/// Recheck the native global unicast and non-privileged port rules.
pub fn tracker_peer_allowed(address: SocketAddr) -> bool {
    Torrent::tracker_peer_allowed(address)
}

impl TorrentSlot {
    /// Reserve a listener-free worker for v1, hybrid or pure v2 metainfo.
    /// No tracker or peer is contacted on registration.
    pub fn reserve_trackers(queue: usize) -> Result<Self, NativeError> {
        Torrent::open_trackers(queue).map(|worker| Self(Some(worker)))
    }
}

impl TorrentSession {
    /// Replace the whole route. A new grant never inherits prior candidates.
    pub fn configure_trackers(
        &mut self,
        transport: Transport,
        policy: TrackerPolicy,
    ) -> Result<(), NativeError> {
        self.handle()?.configure_trackers(transport, policy)
    }

    /// Recheck the filters and attribute all endpoints to approved origins.
    pub fn inspect_route(&mut self) -> Result<TrackerRoute, NativeError> {
        self.handle()?.inspect_route()
    }

    /// Only available with an active grant and a confirmed file selection.
    pub fn tracker_identity(&mut self) -> Result<TrackerIdentity, NativeError> {
        self.handle()?.tracker_identity()
    }

    /// Validate all 1..=128 endpoints before rotating the oldest idle
    /// candidates. Live connections and in-flight handshakes take priority.
    pub fn connect_peers(
        &mut self,
        origin: PeerOrigin,
        peers: &[SocketAddr],
    ) -> Result<PeerAdmission, NativeError> {
        self.handle()?.connect_peers(origin, peers)
    }

    /// Withdraw retries from one authorized origin. Keep existing connections
    /// and any address independently confirmed by another current source.
    pub fn discard_candidates(&mut self, origin: PeerOrigin) -> Result<(), NativeError> {
        self.handle()?.discard_candidates(origin)
    }
}
