//! One authorized source and one disk queue share a revocable generation.

mod checkpoint;
mod disk;
mod layout;
mod metainfo;
mod pex;
mod playback;
mod preferences;
mod statistics;
mod swarm;
mod tracker;
mod transport;
mod waiter;
use crate::{
    NativeError,
    ffi::torrent::{File, MAX_TRANSFER, Torrent},
};
pub use disk::DiskRequest;
pub use layout::{Ingest, Priorities, TorrentFile, TorrentLayout};
pub use metainfo::{TorrentHashes, TorrentMetainfo, V2Piece, inspect_metainfo, verify_piece};
pub use playback::{MAX_READ_BYTES, MAX_READ_REQUESTS};
pub use statistics::DiskStats;
pub use swarm::{ConnectedPeer, SwarmStatus};
pub use tracker::{
    ListenerPolicy, PeerAdmission, PeerOrigin, TrackerIdentity, TrackerPolicy, TrackerRoute,
    TransferCounts, tracker_peer_allowed,
};
pub use transport::Transport;
pub use waiter::DiskWaiter;

/// The owner services one disk ticket at a time. Close and Drop cancel
/// remaining requests and synchronously join the worker. Another thread
/// can learn when a request is waiting, see [Self::disk_waiter].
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
    pending_ticket: Option<crate::ffi::torrent::Request>,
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
    /// A startup failure returns [NativeError::Failed] before authorization
    /// and releases the slot. Retry reservation once resources are available.
    pub fn reserve(queue_limit: usize) -> Result<Self, NativeError> {
        Ok(Self(Some(Torrent::reserve(queue_limit)?)))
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
            files: Vec::new(),
            block: vec![0; MAX_TRANSFER],
            pending_ticket: None,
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
    /// Check the ABI and parse up to 100 MiB of metainfo. Choose a queue
    /// threshold in 1..=1024. On failure no usable session remains.
    pub fn open(queue_limit: usize, metadata: &[u8]) -> Result<Self, NativeError> {
        TorrentSlot::reserve(queue_limit)?.load(metadata)
    }

    /// Poll alerts and return one complete snapshot. After a gap, keep
    /// payload blocked until a separate survey establishes the priorities.
    pub fn inspect(&mut self) -> Result<TorrentLayout, NativeError> {
        let live = self.live.as_mut().ok_or(NativeError::Stale)?;
        if self.files.is_empty() {
            let count = live.inspect(&mut [])?.file_count;
            self.files.resize(file_count(count)?, File::default());
        }
        let raw = live.inspect(&mut self.files)?;
        if raw.file_count as usize != self.files.len() {
            return Err(NativeError::Protocol);
        }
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

    /// Retire the generation once, even if close reports a native failure.
    pub fn close(&mut self) -> Result<(), NativeError> {
        self.pending_ticket = None;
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

// The token budget bounds a native count even for a broken bridge.
// A count query has no priority evidence and never leaves this module.
fn file_count(count: u32) -> Result<usize, NativeError> {
    if count == 0 || count as usize > crate::bencode::TOKENS {
        return Err(NativeError::Protocol);
    }
    Ok(count as usize)
}
