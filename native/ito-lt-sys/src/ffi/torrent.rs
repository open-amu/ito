//! Length-checked calls on a separate registry class from diagnostics.

mod checkpoint;
mod metainfo;
mod pex;
mod playback;
mod preferences;
mod statistics;
mod swarm;
mod tracker;
mod transfer;
mod transport;
mod wait;

use super::{MAX_QUEUE, NativeError, NonZeroU64, check_abi, limit, status};

// Every file requires at least one token, including implicit v2 padding.
use crate::bencode::TOKENS as MAX_TOKENS;
/// One host request spans at most this many contiguous bytes of a piece.
pub(crate) const MAX_TRANSFER: usize = 1 << 20;
pub(crate) const MAX_PIECE: usize = include!("../../../../limits/bt_piece_bytes.inc");
pub(crate) const MAX_META: usize = include!("../../../../limits/bt_metainfo_bytes.inc");

#[repr(C)]
#[derive(Default)]
pub(crate) struct Request {
    pub(crate) ticket: u64,
    pub(crate) offset: u64,
    pub(crate) kind: u32,
    pub(crate) length: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct File {
    pub(crate) bytes: u64,
    pub(crate) padding: u32,
    pub(crate) enabled: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Snapshot {
    pub(crate) loss_epoch: u64,
    pub(crate) payload_bytes: u64,
    pub(crate) piece_length: u32,
    pub(crate) file_count: u32,
    pub(crate) checked: u32,
    pub(crate) paused: u32,
    pub(crate) priorities: u32,
    pub(crate) idle: u32,
    pub(crate) ingest: u32,
    pub(crate) transferring: u32,
    pub(crate) needs_recheck: u32,
}

// SAFETY: Mirrors ito_lt.h. All buffers are copied synchronously. No
// external code can retain a Rust pointer, invoke Rust or throw across C.
unsafe extern "C" {
    fn ito_lt_torrent_open(limit: u32, session: *mut u64) -> u32;
    fn ito_lt_torrent_load(session: u64, meta: *const u8, length: u32) -> u32;
    fn ito_lt_torrent_close(session: u64) -> u32;
    fn ito_lt_torrent_inspect(
        session: u64,
        snapshot: *mut Snapshot,
        files: *mut File,
        capacity: u32,
    ) -> u32;
    fn ito_lt_torrent_select(session: u64, enabled: *const u8, count: u32) -> u32;
    fn ito_lt_torrent_pause(session: u64, paused: u32) -> u32;
    fn ito_lt_torrent_piece(session: u64, piece: u32, data: *const u8, length: u32) -> u32;
    fn ito_lt_torrent_have(session: u64, piece: u32, have: *mut u32) -> u32;
    fn ito_lt_torrent_poll(
        session: u64,
        request: *mut Request,
        data: *mut u8,
        capacity: u32,
    ) -> u32;
    fn ito_lt_torrent_complete(
        session: u64,
        ticket: u64,
        success: u32,
        data: *const u8,
        length: u32,
    ) -> u32;
    fn ito_lt_torrent_post_stats(session: u64) -> u32;
}

pub(crate) struct Torrent(NonZeroU64);
pub use metainfo::BlockProof;
pub(crate) use metainfo::{MetainfoFile, inspect_metainfo, verify_piece};
pub(crate) use wait::DiskWait;

impl Torrent {
    pub(crate) fn reserve(queue: usize) -> Result<Self, NativeError> {
        check_abi()?;
        let queue = limit(queue, MAX_QUEUE)?;
        let mut handle = 0;
        // SAFETY: Unique aligned integer. Only the native registry owns the worker.
        status(unsafe { ito_lt_torrent_open(queue, &mut handle) })?;
        NonZeroU64::new(handle)
            .map(Self)
            .ok_or(NativeError::Protocol)
    }

    pub(crate) fn load(&mut self, meta: &[u8]) -> Result<(), NativeError> {
        let length = limit(meta.len(), MAX_META)?;
        if !crate::validate_metainfo(meta) {
            return Err(NativeError::Invalid);
        }
        // SAFETY: Length exactly describes the initialized bytes for this call.
        status(unsafe { ito_lt_torrent_load(self.0.get(), meta.as_ptr(), length) })
    }

    pub(crate) fn close(self) -> Result<(), NativeError> {
        // SAFETY: Generation-checked token passed by value, consumed once.
        status(unsafe { ito_lt_torrent_close(self.0.get()) })
    }

    pub(crate) fn inspect(&mut self, files: &mut [File]) -> Result<Snapshot, NativeError> {
        let (buffer, count) = if files.is_empty() {
            (core::ptr::null_mut(), 0)
        } else {
            (files.as_mut_ptr(), limit(files.len(), MAX_TOKENS)?)
        };
        let mut raw = Snapshot::default();
        // SAFETY: Query the count with NULL,0 or use a disjoint writable
        // output containing count whole File records for this call.
        status(unsafe { ito_lt_torrent_inspect(self.0.get(), &mut raw, buffer, count) })?;
        Ok(raw)
    }

    pub(crate) fn select(&mut self, enabled: &[bool]) -> Result<(), NativeError> {
        let n = limit(enabled.len(), MAX_TOKENS)?;
        let flags: Vec<_> = enabled.iter().copied().map(u8::from).collect();
        // SAFETY: Each flag is encoded as one byte, alive through the copy.
        status(unsafe { ito_lt_torrent_select(self.0.get(), flags.as_ptr(), n) })
    }

    pub(crate) fn pause(&mut self, paused: bool) -> Result<(), NativeError> {
        // SAFETY: Both values are passed by value and validated in C++.
        status(unsafe { ito_lt_torrent_pause(self.0.get(), paused.into()) })
    }

    pub(crate) fn piece(&mut self, index: u32, data: &[u8]) -> Result<(), NativeError> {
        let n = limit(data.len(), MAX_PIECE)?;
        // SAFETY: The native call copies exactly n readable bytes.
        piece_status(unsafe { ito_lt_torrent_piece(self.0.get(), index, data.as_ptr(), n) })
    }

    pub(crate) fn have(&mut self, index: u32) -> Result<bool, NativeError> {
        let mut value = u32::MAX;
        // SAFETY: The aligned local integer is exclusively borrowed.
        status(unsafe { ito_lt_torrent_have(self.0.get(), index, &mut value) })?;
        flag(value)
    }

    pub(crate) fn post_stats(&mut self) -> Result<(), NativeError> {
        // SAFETY: Only the opaque generation is passed by value.
        status(unsafe { ito_lt_torrent_post_stats(self.0.get()) })
    }

    pub(crate) fn poll(&mut self, data: &mut [u8]) -> Result<Request, NativeError> {
        let n = limit(data.len(), MAX_TRANSFER)?;
        let mut request = Request::default();
        // SAFETY: The scratch buffer is writable for n bytes and disjoint from request.
        status(unsafe { ito_lt_torrent_poll(self.0.get(), &mut request, data.as_mut_ptr(), n) })?;
        Ok(request)
    }

    pub(crate) fn complete(
        &mut self,
        ticket: u64,
        ok: bool,
        data: &[u8],
    ) -> Result<(), NativeError> {
        let n = u32::try_from(data.len()).map_err(|_| NativeError::Protocol)?;
        let ptr = if data.is_empty() {
            core::ptr::null()
        } else {
            data.as_ptr()
        };
        // SAFETY: Replies with no data pass null and zero. Others retain
        // the entire initialized read buffer for the duration of the call.
        status(unsafe { ito_lt_torrent_complete(self.0.get(), ticket, ok.into(), ptr, n) })
    }
}

// Only submission, read polling and direct verification report suspect data. Other
// operations must reject this code as a protocol error.
fn piece_status(code: u32) -> Result<(), NativeError> {
    match code {
        5 => Err(NativeError::PieceRecheckRequired),
        other => status(other),
    }
}

pub(crate) fn flag(raw: u32) -> Result<bool, NativeError> {
    match raw {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(NativeError::Protocol),
    }
}
