//! Receive-only peer exchange is independent of the native dial roster.

use super::{NativeError, TorrentSession};
use core::net::SocketAddrV4;

impl TorrentSession {
    /// Take up to 128 unique, public IPv4 suggestions from authorized peers.
    /// An empty page implies no current suggestions. The host must recheck
    /// authorization before calling [Self::connect_peers] with any of them.
    pub fn poll_pex(&mut self) -> Result<Vec<SocketAddrV4>, NativeError> {
        self.handle()?.poll_pex()
    }
}
