//! One authorized source and one disk queue share a revocable generation.

mod checkpoint;
mod disk;
mod layout;
mod playback;
mod swarm;
mod tracker;
mod transport;
use crate::{
    NativeError,
    ffi::torrent::{BLOCK, File, MAX_FILES, Torrent},
};
pub use disk::DiskRequest;
pub use layout::{Ingest, Priorities, TorrentFile, TorrentLayout};
pub use playback::{MAX_READ_BYTES, MAX_READ_REQUESTS};
pub use swarm::SwarmStatus;
pub use tracker::{
    PeerAdmission, PeerOrigin, TrackerIdentity, TrackerPolicy, TrackerRoute, tracker_peer_allowed,
};
pub use transport::Transport;

/// Only [Self::service] can satisfy disk requests. Close and Drop cancel
/// remaining requests and synchronously join the worker.
///
/// ```
/// use ito_lt_sys::TorrentSession;
/// fn retire(owner:&mut TorrentSession){let _=owner.close();}
/// ```
/// ```compile_fail
/// use ito_lt_sys::TorrentSession;
/// fn retire(owner:&mut TorrentSession){let _=owner.close(); owner.live=None;}
/// ```
pub struct TorrentSession {
    live: Option<Torrent>,
    files: Vec<File>,
    block: Vec<u8>,
}

/// One of eight workers, reserved before dispatch authorization.
/// Explicit close or Drop synchronously releases an unused reservation.
///
/// ```
/// use ito_lt_sys::TorrentSlot;
/// fn retire(slot: TorrentSlot) { let _ = slot.close(); }
/// ```
/// ```compile_fail
/// use ito_lt_sys::TorrentSlot;
/// fn retire(slot: TorrentSlot) { let _ = slot.close(); let _ = slot.load(b"de"); }
/// ```
pub struct TorrentSlot(Option<Torrent>);

impl TorrentSlot {
    /// Reserve a worker with alert threshold 1..=1024. On [NativeError::Busy]
    /// wait for an existing owner to retire before registering another.
    pub fn reserve(queue_limit: usize) -> Result<Self, NativeError> {
        Ok(Self(Some(Torrent::reserve(queue_limit)?)))
    }

    /// Restrict discovery and payloads to a single 127.0.0.1 TCP port.
    /// Registration makes no connection. Use [Self::load_magnet] after dispatch.
    pub fn reserve_loopback(
        queue_limit: usize,
        port: core::num::NonZeroU16,
    ) -> Result<Self, NativeError> {
        Ok(Self(Some(Torrent::loopback(queue_limit, port)?)))
    }

    /// Bind one hash-only magnet (at most 4096 bytes). Until metainfo
    /// arrives [TorrentSession::inspect] returns [NativeError::Busy].
    pub fn load_magnet(self, magnet: &str) -> Result<TorrentSession, NativeError> {
        self.attach(|handle| handle.load_magnet(magnet.as_bytes()))
    }

    /// Consume this reservation to load exactly one authorized torrent.
    /// A rejected or uncertain load retires the worker before returning.
    pub fn load(self, metadata: &[u8]) -> Result<TorrentSession, NativeError> {
        self.attach(|handle| handle.load(metadata))
    }

    fn attach(
        mut self,
        load: impl FnOnce(&mut Torrent) -> Result<(), NativeError>,
    ) -> Result<TorrentSession, NativeError> {
        let mut handle = self.0.take().ok_or(NativeError::Stale)?;
        if let Err(error) = load(&mut handle) {
            handle.close()?;
            return Err(error);
        }
        Ok(TorrentSession {
            live: Some(handle),
            files: vec![File::default(); MAX_FILES],
            block: vec![0; BLOCK],
        })
    }

    /// Release an unused reservation and join its worker.
    pub fn close(mut self) -> Result<(), NativeError> {
        self.0.take().ok_or(NativeError::Stale)?.close()
    }
}
impl Drop for TorrentSlot {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.close();
        }
    }
}

impl TorrentSession {
    /// Check the ABI and parse up to 4 MiB of metainfo. Choose a queue
    /// threshold in 1..=1024. On failure no usable session remains.
    pub fn open(queue_limit: usize, metadata: &[u8]) -> Result<Self, NativeError> {
        TorrentSlot::reserve(queue_limit)?.load(metadata)
    }

    /// Poll alerts and return one complete snapshot. After a gap, keep
    /// payload blocked until a separate survey establishes the priorities.
    pub fn inspect(&mut self) -> Result<TorrentLayout, NativeError> {
        let live = self.live.as_mut().ok_or(NativeError::Stale)?;
        let raw = live.inspect(&mut self.files)?;
        TorrentLayout::decode(raw, &self.files)
    }

    /// Issue a single new priority assignment. Inspect for readback.
    pub fn select(&mut self, enabled: &[bool]) -> Result<(), NativeError> {
        self.handle()?.select(enabled)
    }

    /// Request pause or resume. Inspect for completion.
    pub fn pause(&mut self, paused: bool) -> Result<(), NativeError> {
        self.handle()?.pause(paused)
    }

    /// Query motion even before metainfo exists. A pending fence returns [NativeError::Busy].
    pub fn paused(&mut self) -> Result<bool, NativeError> {
        self.handle()?.paused()
    }

    /// Authorize the loopback peer after the host has committed the observed priorities.
    pub fn start_transfer(&mut self) -> Result<(), NativeError> {
        self.handle()?.start()
    }

    /// Invalidate the paused picker's previous state before changing routes.
    /// Wait for a fresh checked, idle observation before assigning priorities.
    pub fn reset(&mut self) -> Result<(), NativeError> {
        self.handle()?.reset()
    }

    /// Rehash one previously verified piece while still paused after a reset.
    pub fn recheck(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        self.handle()?.recheck(index, data)
    }

    /// Supply one selected piece including synthetic zero padding. Only
    /// [Self::have] proves that libtorrent has accepted its hash.
    /// [NativeError::PieceRecheckRequired] rejects writes until a paused reset.
    pub fn submit_piece(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        self.handle()?.piece(index, data)
    }

    /// Query zero-based possession, excluding suspect pieces until a paused reset.
    pub fn have(&mut self, index: u32) -> Result<bool, NativeError> {
        self.handle()?.have(index)
    }

    /// Request an asynchronous diagnostic sample.
    pub fn post_stats(&mut self) -> Result<(), NativeError> {
        self.handle()?.post_stats()
    }

    /// Service at most one disk ticket without waiting. None means no work.
    /// An operation error is reported to the worker before returning it.
    /// Unwinding the Rust closure also fails the ticket locally.
    pub fn service<E>(
        &mut self,
        apply: impl FnOnce(DiskRequest<'_>) -> Result<(), E>,
    ) -> Result<Option<Result<(), E>>, NativeError> {
        disk::service(
            self.live.as_mut().ok_or(NativeError::Stale)?,
            &mut self.block,
            apply,
        )
    }

    /// Retire the generation once, even if close reports a native failure.
    pub fn close(&mut self) -> Result<(), NativeError> {
        self.live.take().ok_or(NativeError::Stale)?.close()
    }

    fn handle(&mut self) -> Result<&mut Torrent, NativeError> {
        self.live.as_mut().ok_or(NativeError::Stale)
    }
}

impl Drop for TorrentSession {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests;
