//! Local peer discovery and upload authorization are separate. The native
//! layer accepts only explicitly resolved loopback ports, never tracker URLs.

use super::{NativeError, Torrent, TorrentSession, TorrentSlot};
use core::num::NonZeroU16;

/// One completed handshake at the time of an explicit inspection. Never
/// persist it or use the observation as authority to connect.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectedPeer {
    /// Remote endpoint observed on this connection.
    pub address: core::net::SocketAddr,
    /// Untrusted display name. Empty if absent, unsafe or over 64 bytes.
    pub client: String,
    /// Advertised piece fraction in millionths, independent of local verification.
    pub progress_ppm: u32,
    /// Current download payload rate from this peer.
    pub download_bytes_per_second: u32,
    /// Current upload payload rate to this peer.
    pub upload_bytes_per_second: u32,
}

impl core::fmt::Debug for ConnectedPeer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConnectedPeer").finish_non_exhaustive()
    }
}

/// Current evidence from a controlled peer session. Counter baselines
/// are per session and never imply permission to share a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwarmStatus {
    /// Local TCP port. Zero until the listener is ready.
    pub listen_port: u16,
    /// Peers reporting RC4 or an encrypted handshake.
    pub encrypted_peers: u32,
    /// Connected peers without encryption after completing the handshake.
    pub plaintext_peers: u32,
    /// Possession bitmap weighted by piece size, excluding suspect pieces.
    /// This measurement does not authorize reads or imply persistence.
    pub accepted_bytes: u64,
    /// Subset of connected peers that initiated the connection.
    pub incoming_peers: u32,
    /// Outgoing peers with a completed handshake, negotiated `ut_pex` and
    /// current authorization to supply suggestions, regardless of origin.
    pub pex_peers: u32,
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
    /// Physical download ceiling in bytes per second, or None when unlimited.
    pub download_limit: Option<u32>,
    /// Physical upload ceiling in bytes per second, or None when unlimited.
    pub upload_limit: Option<u32>,
}

impl TorrentSlot {
    /// Restrict discovery and payloads to a single 127.0.0.1 TCP port.
    /// Registration makes no connection. Use [Self::load_magnet] after dispatch.
    pub fn reserve_loopback(queue_limit: usize, port: NonZeroU16) -> Result<Self, NativeError> {
        Ok(Self(Some(Torrent::loopback(queue_limit, port)?)))
    }

    /// Bind one hash-only magnet (at most 4096 bytes). Until metainfo
    /// arrives [TorrentSession::inspect] returns [NativeError::Busy].
    pub fn load_magnet(self, magnet: &str) -> Result<TorrentSession, NativeError> {
        self.attach(|handle| handle.load_magnet(magnet.as_bytes()))
    }

    /// Reserve one worker with a loopback-only listener and 1..=8 distinct
    /// outbound seed ports. Both limits are bytes per second in 1..=1431655764.
    /// Only encrypted TCP peers may connect. No payload flows until the
    /// host starts transfer. Close or drop to release the listener.
    pub fn reserve_swarm(
        queue_limit: usize,
        ports: &[NonZeroU16],
        download_limit: u32,
        upload_limit: u32,
    ) -> Result<Self, NativeError> {
        Torrent::open_swarm(queue_limit, ports, download_limit, upload_limit, false)
            .map(|torrent| Self(Some(torrent)))
    }

    /// Use plaintext TCP on the same isolated loopback route as
    /// [Self::reserve_swarm]. Only for explicitly authorized local comparisons.
    /// Close or drop the slot to cancel and release the listener.
    pub fn reserve_plaintext_swarm(
        queue_limit: usize,
        ports: &[NonZeroU16],
        download_limit: u32,
        upload_limit: u32,
    ) -> Result<Self, NativeError> {
        Torrent::open_swarm(queue_limit, ports, download_limit, upload_limit, true)
            .map(|torrent| Self(Some(torrent)))
    }
}

impl TorrentSession {
    /// Read completed handshakes on the active transfer, up to the build's
    /// connection limit. No observation is retained by the bridge.
    pub fn connected_peers(&mut self) -> Result<Vec<ConnectedPeer>, NativeError> {
        self.handle()?.connected_peers()
    }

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
