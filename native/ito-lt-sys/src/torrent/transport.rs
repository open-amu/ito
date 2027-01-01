//! An outbound ceiling alone admits no endpoint. The session still denies
//! all addresses and ports and owns no peer or listener.

use super::{NativeError, TorrentSession};

/// A verified closure or an outbound TCP configuration. Connections
/// always have a positive ceiling. Each absent rate is unlimited.
///
/// ```
/// use ito_lt_sys::Transport;
/// let grant = Transport::outbound_tcp(1, None, Some(1024)).expect("bounded upload");
/// assert_eq!(grant.limits(), Some((1, None, Some(1024))));
/// assert_eq!(Transport::CLOSED.limits(), None);
/// ```
///
/// ```compile_fail
/// use ito_lt_sys::Transport;
/// let invalid = Transport(Some((0, None, Some(0))));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Transport(Option<(u32, Option<u32>, Option<u32>)>);

impl Transport {
    /// Disable the transport and retain the closed address filters.
    pub const CLOSED: Self = Self(None);

    pub(crate) const MAX_SESSION_CONNECTIONS: u32 =
        include!("../../../../limits/bt_session_connections.inc");
    pub(crate) const MAX_RATE: u32 = include!("../../../../limits/bt_session_rate.inc");

    /// Finite rates are in bytes per second. Reject zero and values
    /// beyond the per-session limits in the native build.
    pub fn outbound_tcp(
        connections: u32,
        download: Option<u32>,
        upload: Option<u32>,
    ) -> Option<Self> {
        if !(1..=Self::MAX_SESSION_CONNECTIONS).contains(&connections)
            || download.is_some_and(|rate| !(1..=Self::MAX_RATE).contains(&rate))
            || upload.is_some_and(|rate| !(1..=Self::MAX_RATE).contains(&rate))
        {
            return None;
        }
        Some(Self(Some((connections, download, upload))))
    }

    /// Connection, download and upload limits. Closed sessions grant none.
    pub const fn limits(self) -> Option<(u32, Option<u32>, Option<u32>)> {
        self.0
    }
}

impl TorrentSession {
    /// Set the transport on a managed session without granting any candidate.
    /// Dedicated loopback sessions cannot be converted into managed sessions.
    /// Inspect the physical state independently, including after a lost reply.
    pub fn configure_transport(&mut self, transport: Transport) -> Result<(), NativeError> {
        self.handle()?.configure_transport(transport)
    }

    /// Recheck native switches, filters, bandwidth classes and the absence
    /// of physical network resources. Never substitute a cached request.
    pub fn inspect_transport(&mut self) -> Result<Transport, NativeError> {
        self.handle()?.inspect_transport()
    }
}
