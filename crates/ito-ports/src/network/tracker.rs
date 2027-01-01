//! Neither replies nor errors may carry a URL, passkey or a server message.

use super::{NetworkAction, NetworkDriver, PeerFamilies};
use crate::sources::{SealedMetadata, SealedSources};
use alloc::vec::Vec;
use core::{net::SocketAddr, num::NonZeroU16};
use ito_domain::{NetworkCapability, SelectionKey};

/// Candidate cap per announce. Enforce separate limits on the whole wire reply.
pub const MAX_TRACKER_PEERS: usize = 128;

/// Opaque, profile-keyed correspondence for a single task and address.
/// Keep in memory only. It never replaces source or route authentication.
///
/// ```
/// use ito_ports::network::TrackerKey;
/// let first = TrackerKey::new([1; 32]);
/// assert!(first == first);
/// ```
/// ```compile_fail
/// use ito_ports::network::TrackerKey;
/// let first = TrackerKey::new([1; 32]);
/// let _ = first.0;
/// ```
/// ```compile_fail
/// use ito_ports::network::TrackerKey;
/// let _ = format!("{:?}", TrackerKey::new([1; 32]));
/// ```
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct TrackerKey([u8; 32]);

impl TrackerKey {
    /// Wrap the trusted vault's address tag. Never use a source ordinal,
    /// the batch commitment, or a public digest of the tracker URL.
    pub const fn new(tag: [u8; 32]) -> Self {
        Self(tag)
    }
}

/// One-based position in a single writer's authenticated batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackerSlot {
    /// First-occurrence order at acceptance.
    Initial(NonZeroU16),
    /// Later verified outer metainfo.
    Metadata(NonZeroU16),
}

/// Each transport requires its own permission and source evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackerProtocol {
    /// Direct HTTP announce.
    Http,
    /// HTTPS authenticated against the original endpoint.
    Https,
    /// Direct UDP announce.
    Udp,
}

impl TrackerProtocol {
    /// The permission required for an authenticated tracker of this kind.
    pub const fn capability(self) -> NetworkCapability {
        match self {
            Self::Http => NetworkCapability::HttpTracker,
            Self::Https => NetworkCapability::HttpsTracker,
            Self::Udp => NetworkCapability::UdpTracker,
        }
    }
}

/// One observation of a public transfer, never an instruction to a writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackerEvent {
    /// Beginning an authorized transfer.
    Started,
    /// Routine update or a request for fresh peers on a replacement route.
    Update,
    /// The whole torrent has completed.
    Completed,
    /// A final authorized notice, never sent after withdrawal.
    Stopped,
}

/// Transient wire identity and counters, intentionally not printable.
pub struct Announce {
    /// Local failure handling only. Never disclose this on the wire.
    pub privacy: ito_domain::SourcePrivacy,
    /// Verified transfer port. Send zero when absent. A proxy never publishes a port.
    pub port: Option<NonZeroU16>,
    /// Verified first hop for both tracker and peer traffic. None requires a direct transport.
    pub proxy: Option<super::ProxyEndpoint>,
    /// Local candidate budget only. Never send an address hint.
    pub families: PeerFamilies,
    /// Must match the decrypted tracker scheme.
    pub protocol: TrackerProtocol,
    /// Wire topic. Use v1 when present, otherwise the first 20 bytes of v2.
    pub info_hash: [u8; 20],
    /// The same identity used in the peer handshake.
    pub peer_id: [u8; 20],
    /// Random tracker key for the running session.
    pub key: u32,
    /// Payload bytes downloaded in this session.
    pub downloaded: u64,
    /// Unverified torrent bytes including unselected files.
    pub left: u64,
    /// Payload bytes uploaded in this session.
    pub uploaded: u64,
    /// Current tracker event.
    pub event: TrackerEvent,
    /// Positive number of peers to request, bounded by MAX_TRACKER_PEERS.
    pub num_want: u16,
}

/// Ephemeral observations. Every candidate still needs a fresh grant.
pub struct TrackerReply {
    /// Requested interval in seconds, subject to the scheduler's bounds.
    pub interval: u32,
    /// Station minimum in seconds, including on a replacement route. Zero when absent.
    pub min_interval: u32,
    /// At most num_want distinct public peers in wire order. Never log or persist.
    pub peers: Vec<SocketAddr>,
}

/// Sanitized failures at the tracker boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackerError {
    /// Fix the request before trying again.
    Invalid,
    /// Re-evaluate the route and permissions.
    Forbidden,
    /// Discard the result. A new grant is required.
    Cancelled,
    /// The profile key must be unlocked before trying again.
    KeyUnavailable,
    /// Repair platform trust and rebuild the client before retrying HTTPS.
    TrustUnavailable,
    /// Local capacity or resolution is pending. No tracker was contacted.
    /// Retry this site later.
    Busy,
    /// Retry this site after backoff. The route cannot establish a site failure.
    RouteUnavailable,
    /// The tracker transport is unavailable.
    Unavailable,
    /// First TCP hop timed out before sending HTTP. Back off and retry.
    ConnectTimeout,
    /// Budget expired outside TCP connect. Back off before retrying.
    Timeout,
    /// A fixed input or response budget was exceeded.
    Limit,
    /// The tracker declined this request.
    Rejected,
    /// Stop consuming the malformed reply.
    Malformed,
}

/// Reported by the owner of the exact registered torrent. Not printable.
pub struct TrackerIdentity {
    /// Address families verified by the transfer owner for this route.
    pub families: PeerFamilies,
    /// Actual authorized transfer listener. Excludes discovery sockets and proxy ports.
    pub port: Option<NonZeroU16>,
    /// Verified first hop for both tracker and peer traffic. None requires a direct transport.
    pub proxy: Option<super::ProxyEndpoint>,
    /// The first outbound handshake topic, never proof of full content identity.
    pub info_hash: [u8; 20],
    /// Must agree with the handshake on this session.
    pub peer_id: [u8; 20],
    /// Random key scoped to this session.
    pub key: u32,
    /// Payload downloaded since this session began.
    pub downloaded: u64,
    /// Payload uploaded since this session began.
    pub uploaded: u64,
    /// Remaining torrent bytes including unselected files.
    pub left: u64,
}

/// Hand off candidates separately from settings. Never pass URLs or secrets to the driver.
pub trait TrackerDriver: NetworkDriver {
    /// Require a matching, active, publicly identified torrent and selection.
    fn tracker_identity(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<TrackerIdentity, TrackerError>;

    /// Pin a private writer to one slot until a definite failure. Refuse
    /// other slots while healthy. A switch must withdraw all connections
    /// and queued peers and return Cancelled for a fresh network grant.
    /// Drivers without this guarantee cannot serve private announcements.
    fn select_private_tracker(
        &self,
        _action: &NetworkAction,
        _slot: TrackerSlot,
    ) -> Result<(), TrackerError> {
        Err(TrackerError::Forbidden)
    }

    /// Allow a subsequent switch only on the matching current route.
    /// A missed notice keeps the current tracker for its next retry.
    fn private_tracker_failed(&self, _action: &NetworkAction, _slot: TrackerSlot) {}

    /// Recheck the exact route, selection, protocol, addresses and resource
    /// limits at use. Withdrawal must also discard queued candidates.
    fn connect_peers(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
        origin: TrackerProtocol,
        peers: &[SocketAddr],
    ) -> Result<(), TrackerError>;
}

/// Separate authenticated namespaces, even if the slot numbers match.
#[derive(Clone, Copy)]
pub enum TrackerSources<'a> {
    /// Immutable accepted sources.
    Initial(&'a SealedSources),
    /// Later host-verified outer metainfo.
    Metadata(&'a SealedMetadata),
}

/// Trusted host transport. No plaintext endpoint crosses this port.
pub trait TrackerClient {
    /// Bind scheduling for an editable public tracker to its authenticated
    /// address. The client must reject a different batch before sending.
    /// Immutable sources and private writers retain their original slots.
    fn tracker_key(&self) -> Option<TrackerKey> {
        None
    }

    /// Non-blocking withdrawal before I/O or peer handoff. Cannot authorize delivery.
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Authenticate the whole batch before using its one-based ordinal.
    /// Consult current before I/O and between bounded waits. Close sockets
    /// before returning and never follow redirects or fall back to direct I/O.
    fn announce(
        &self,
        sources: TrackerSources<'_>,
        ordinal: u16,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError>;
}
