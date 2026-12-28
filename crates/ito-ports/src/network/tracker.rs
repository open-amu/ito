//! Neither replies nor errors may carry a URL, passkey or a server message.

use super::{NetworkAction, NetworkDriver, PeerFamilies};
use crate::sources::{SealedMetadata, SealedSources};
use alloc::vec::Vec;
use core::{net::SocketAddr, num::NonZeroU16};
use ito_domain::SelectionKey;

/// Maximum candidates requested or delivered per announce. The client
/// must charge the entire wire reply to its own parsing and size limits.
pub const MAX_TRACKER_PEERS: usize = 128;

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

/// One observation of a public transfer, never an instruction to a writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackerEvent {
    /// Beginning an authorized transfer.
    Started,
    /// Periodic update.
    Update,
    /// The whole torrent has completed.
    Completed,
    /// A final authorized notice, never sent after withdrawal.
    Stopped,
}

/// Transient wire identity and counters, intentionally not printable.
pub struct Announce {
    /// Verified transfer port. Send zero when absent. A proxy never publishes a port.
    pub port: Option<NonZeroU16>,
    /// Verified first hop for both tracker and peer traffic. None requires a direct transport.
    pub proxy: Option<super::ProxyEndpoint>,
    /// Apply the shared budget to these candidate families only. This
    /// is local admission metadata, never a tracker parameter or IP hint.
    pub families: PeerFamilies,
    /// Must match the decrypted tracker scheme.
    pub protocol: TrackerProtocol,
    /// Wire hash for this transfer.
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
    /// At most num_want distinct public candidates across eligible families.
    /// Preserve wire order among the selected records.
    /// Never logged or persisted.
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
    /// All local client slots are occupied. Retry this site later.
    Busy,
    /// The tracker transport is unavailable.
    Unavailable,
    /// The first TCP hop did not connect in time. Back off before retrying
    /// on the same authorized route. No HTTP request was transmitted.
    ConnectTimeout,
    /// The overall budget expired outside TCP connection establishment.
    /// Back off before the next authorized request.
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
    /// The actual torrent wire identity.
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

/// Candidate ingestion is separate from network configuration. Never pass
/// tracker URLs or secrets to a driver, even on failure.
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
    /// Non-blocking withdrawal signal for a returned batch that is still
    /// waiting for a driver turn. This cannot authorize a delivery.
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
