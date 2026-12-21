//! Local peer discovery and upload authorization are separate. The native
//! layer accepts only explicitly resolved loopback ports, never tracker URLs.

use super::{NativeError, Torrent, TorrentSession, TorrentSlot};
use core::num::NonZeroU16;

/// Current evidence from a controlled loopback session. Counter baselines
/// are per session and never imply permission to share a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwarmStatus {
    /// Local TCP port. Zero until the listener is ready.
    pub listen_port: u16,
    /// Connected peers reporting encrypted payload after the handshake.
    pub encrypted_peers: u32,
    /// Subset of encrypted peers that initiated the connection.
    pub incoming_peers: u32,
    /// Current authorization for verified, selected pieces.
    pub upload_enabled: bool,
    /// Upload is authorized and at least one complete selected piece is held.
    pub eligible: bool,
    /// Upload payload only, accumulated across pauses within this session.
    pub uploaded_bytes: u64,
    /// Outstanding upload blocks, including buffers still owned by peers.
    pub upload_pending: u32,
    /// Cumulative number of rejected requests including queue pressure.
    pub upload_rejected: u64,
    /// An upload read or verification failed. Recheck before reauthorizing.
    pub upload_fault: bool,
    /// Effective download ceiling in bytes per second.
    pub download_limit: u32,
    /// Effective upload ceiling in bytes per second.
    pub upload_limit: u32,
}

impl TorrentSlot {
    /// Reserve one worker with a loopback-only listener and 1..=8 distinct
    /// outbound seed ports. Both limits are bytes per second in 1..i32::MAX.
    /// Only encrypted TCP peers may connect. No payload flows until the
    /// host starts transfer. Close or drop to release the listener.
    pub fn reserve_swarm(
        queue_limit: usize,
        ports: &[NonZeroU16],
        download_limit: u32,
        upload_limit: u32,
    ) -> Result<Self, NativeError> {
        Torrent::open_swarm(queue_limit, ports, download_limit, upload_limit)
            .map(|torrent| Self(Some(torrent)))
    }
}

impl TorrentSession {
    /// Read the controlled swarm without authorizing transfer. Non-swarm
    /// sessions return [NativeError::Invalid].
    pub fn swarm(&mut self) -> Result<SwarmStatus, NativeError> {
        self.handle()?.swarm()
    }

    /// Enable sharing after transfer admission, or revoke it idempotently.
    /// A pause, reset, alert gap or failed read withdraws the grant. Poll
    /// [Self::swarm] for outstanding buffers before claiming a drain.
    pub fn set_upload(&mut self, enabled: bool) -> Result<(), NativeError> {
        self.handle()?.set_upload(enabled)
    }
}

#[cfg(test)]
mod tests;
