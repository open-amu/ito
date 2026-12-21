//! One metainfo buffer and one disk queue share a revocable generation.

mod disk;
mod layout;

pub use disk::DiskRequest;
pub use layout::{Ingest, Priorities, TorrentFile, TorrentLayout};

use crate::{
    NativeError,
    ffi::torrent::{BLOCK, File, MAX_FILES, Torrent},
};

/// One offline libtorrent worker with no filesystem or peer access. Only
/// [Self::service] can satisfy its I/O. Explicit close and Drop cancel
/// unfinished requests and synchronously join the native worker.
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

/// One of eight offline workers, reserved before dispatch authorization.
/// It cannot load peer data or issue disk requests until [Self::load].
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

    /// Consume this reservation to load exactly one authorized torrent.
    /// A rejected or uncertain load retires the worker before returning.
    pub fn load(mut self, metadata: &[u8]) -> Result<TorrentSession, NativeError> {
        let mut handle = self.0.take().ok_or(NativeError::Stale)?;
        if let Err(error) = handle.load(metadata) {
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
        let raw = self
            .live
            .as_mut()
            .ok_or(NativeError::Stale)?
            .inspect(&mut self.files)?;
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

    /// Supply one selected piece including synthetic zero padding. Only
    /// [Self::have] proves that libtorrent has accepted its hash.
    pub fn submit_piece(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        self.handle()?.piece(index, data)
    }

    /// Query verified possession using the original zero-based index.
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
