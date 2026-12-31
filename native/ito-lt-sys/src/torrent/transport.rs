//! An outbound ceiling alone admits no endpoint. The session still denies
//! all addresses and ports and owns no peer or listener.

use super::{NativeError, TorrentSession};

/// A verified closure or a finite, outbound-only TCP configuration.
/// All rates are in bytes per second.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Transport(Option<(u32, u32, u32)>);

impl Transport {
    /// Disable the transport and retain the closed address filters.
    pub const CLOSED: Self = Self(None);

    pub(crate) const MAX_SESSION_CONNECTIONS: u32 =
        include!("../../../../limits/bt_session_connections.inc");
    pub(crate) const MAX_RATE: u32 = include!("../../../../limits/bt_session_rate.inc");

    /// Reject a zero or a value beyond the per-session limits in the native build.
    pub fn outbound_tcp(connections: u32, download: u32, upload: u32) -> Option<Self> {
        if !(1..=Self::MAX_SESSION_CONNECTIONS).contains(&connections)
            || !(1..=Self::MAX_RATE).contains(&download)
            || !(1..=Self::MAX_RATE).contains(&upload)
        {
            return None;
        }
        Some(Self(Some((connections, download, upload))))
    }

    /// Connection, download and upload limits. Closed sessions grant none.
    pub const fn limits(self) -> Option<(u32, u32, u32)> {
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
