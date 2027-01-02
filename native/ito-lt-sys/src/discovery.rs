//! Profile-local discovery, independent of the transfer socket and its
//! binding. No topic, routing table or candidate survives revocation.

pub use crate::ffi::discovery::DiscoveryGrant;
use crate::{NativeError, ffi::discovery::Handle};
use core::net::{IpAddr, SocketAddr};

/// Maximum complete bootstrap list, before admission.
pub const MAX_DHT_BOOTSTRAP: usize = 16;
/// Maximum raw peers in one copied candidate page.
pub const MAX_DHT_PEERS: usize = 128;
/// Maximum live topics on one discovery worker.
pub const MAX_DHT_TOPICS: usize = 8;

/// Authority of one immutable UDP worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum DiscoveryMode {
    /// Participate as a public node. Close the whole owner to withdraw.
    Node = 0,
    /// Query only. A local NAT address cannot advertise a port.
    ReadOnly = 1,
    /// Issue individually revocable queries and explicit announcements
    /// from a global address. Never answer incoming DHT requests.
    Client = 2,
}

/// Observations of the native UDP owner. A lost batch closes discovery
/// before its status is reported. Reauthorize and create a new worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveryStatus {
    /// The native DHT is active and has no TCP listener, torrents or mappings.
    pub running: bool,
    /// An initial routing table traversal has completed.
    pub bootstrapped: bool,
    /// Read back the effective DHT role.
    pub mode: DiscoveryMode,
    /// Actual UDP socket port, zero after retirement.
    pub port: u16,
    /// Locally submitted KRPC datagrams, not proof of receipt.
    pub sent: u64,
    /// Rejected incoming and outgoing KRPC datagrams and send failures.
    pub dropped: u64,
    /// The worker has retired after loss of a complete observation.
    pub lost: bool,
}

/// Untrusted suggestions, never authority to connect. Multiple pages may
/// arrive per lookup or announcement. Recheck the topic and grant at use.
pub struct DiscoveryReply {
    /// Public wire topic supplied by the caller.
    pub topic: [u8; 20],
    /// Unique, globally routable endpoints in this worker's address family.
    pub peers: Vec<SocketAddr>,
}

/// One UDP worker per local address and family. The host must release
/// each withdrawn client grant and close the worker at the last
/// withdrawal. Full nodes always require complete closure.
/// No public bootstrap defaults, names, file handles or implicit announces.
///
/// ```
/// use ito_lt_sys::DiscoverySession;
/// fn transfer(owner: DiscoverySession) { std::thread::spawn(move || drop(owner)); }
/// ```
/// ```compile_fail
/// use ito_lt_sys::DiscoverySession;
/// fn transfer(owner: DiscoverySession) {
///     std::thread::spawn(move || drop(owner));
///     let _ = owner.status();
/// }
/// ```
pub struct DiscoverySession {
    owner: Handle,
}

impl DiscoverySession {
    /// Bind an assigned global unicast address or, in read-only mode, an
    /// RFC 1918 or RFC 6598 IPv4 address. Bootstrap only from 1–16 distinct public
    /// endpoints of the same address family. Use separate
    /// workers for IPv4 and IPv6. Each owns a UDP socket, a routing table
    /// and up to 64 pages of pending replies until closed or retired.
    pub fn new(
        local: IpAddr,
        bootstrap: &[SocketAddr],
        mode: DiscoveryMode,
    ) -> Result<Self, NativeError> {
        Ok(Self {
            owner: Handle::open(local, bootstrap, mode)?,
        })
    }

    /// Inspect physical sockets and DHT state. Wait for bootstrap before
    /// issuing queries. An observation failure requires retirement.
    pub fn status(&self) -> Result<DiscoveryStatus, NativeError> {
        self.owner.inspect()
    }

    /// Queue a lookup and return the topic's grant. A repeat uses the
    /// same grant until release. Busy means bootstrap, the 30 second
    /// interval or the traversal budget still blocks submission. Retry
    /// only while authorized. A ninth simultaneous topic is invalid.
    pub fn lookup(&mut self, topic: [u8; 20]) -> Result<DiscoveryGrant, NativeError> {
        self.owner.query(topic, 0)
    }

    /// Stop a lookup or announcement synchronously and discard its queued
    /// replies. An old or foreign grant returns Stale. Full nodes
    /// return Invalid. On failure close the session before replacing it.
    pub fn release(&mut self, grant: DiscoveryGrant) -> Result<(), NativeError> {
        self.owner.release(grant)
    }

    /// Advertise the authorized transfer listener, never an implicit
    /// discovery port. Read-only workers reject announcements. The 30s
    /// cooldown is independent of lookups. Queueing does not imply success.
    pub fn announce(&mut self, topic: [u8; 20], port: u16) -> Result<DiscoveryGrant, NativeError> {
        if port < 1024 {
            return Err(NativeError::Invalid);
        }
        self.owner.query(topic, port)
    }

    /// Consume one available page. None is not proof of no peers. Failed
    /// means discard buffered observations and inspect the loss indicator.
    pub fn poll(&mut self) -> Result<Option<DiscoveryReply>, NativeError> {
        self.owner.poll()
    }

    /// Revoke the native slot and join the network thread. Drop performs
    /// the same synchronous cleanup if the owner is still active.
    pub fn close(self) -> Result<(), NativeError> {
        self.owner.close()
    }
}
