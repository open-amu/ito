//! Decode only complete, canonical snapshots. Never reinterpret malformed flags.

use crate::{
    NativeError,
    ffi::torrent::{BLOCK, File, MAX_PIECE, Snapshot, flag},
};

/// Evidence for the latest priority assignment, independent of pause state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priorities {
    /// No assignment issued.
    Unset,
    /// Await a complete observation without resending.
    Pending,
    /// Successful notification and matching readback.
    Confirmed,
    /// A fresh, independent survey after an alert gap matched the assignment.
    Surveyed,
}

/// Status of one whole-piece operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ingest {
    /// No unfinished piece. Query possession separately.
    Idle,
    /// Writes, hashing or a failure fence are pending.
    Pending,
    /// Verification failed. No client may use those bytes.
    Rejected,
}

/// One native slot. Metainfo names never cross the bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TorrentFile {
    /// Logical length in the piece span.
    pub bytes: u64,
    /// Padding is synthetic and has no host file.
    pub padding: bool,
    /// Actual libtorrent priority is nonzero.
    pub enabled: bool,
}

/// Complete readback of one session, in native slot order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TorrentLayout {
    /// Sticky alert loss counter.
    pub loss_epoch: u64,
    /// Network payload received, excluding local piece submissions.
    pub payload_bytes: u64,
    /// Nominal piece size in bytes.
    pub piece_length: u32,
    /// Every slot, including padding.
    pub files: Vec<TorrentFile>,
    /// Initial verification completed.
    pub checked: bool,
    /// A read invalidated at least one piece since the last picker reset.
    /// Pause and reset before restoring possession, even when checked.
    pub needs_recheck: bool,
    /// Observed pause state.
    pub paused: bool,
    /// The peer payload gate is open for the authorized selection.
    pub transferring: bool,
    /// Evidence for the current priorities.
    pub priorities: Priorities,
    /// No outstanding disk jobs.
    pub idle: bool,
    /// State of the last submitted piece.
    pub ingest: Ingest,
}

impl TorrentLayout {
    pub(super) fn decode(raw: Snapshot, files: &[File]) -> Result<Self, NativeError> {
        if raw.transferring != 0
            && (raw.checked != 1 || raw.paused != 0 || !matches!(raw.priorities, 2 | 3))
        {
            return Err(NativeError::Protocol);
        }
        Ok(Self {
            loss_epoch: raw.loss_epoch,
            payload_bytes: raw.payload_bytes,
            piece_length: raw.piece_length,
            files: decode_files(raw.piece_length, raw.file_count, files)?,
            checked: flag(raw.checked)?,
            needs_recheck: flag(raw.needs_recheck)?,
            paused: flag(raw.paused)?,
            transferring: flag(raw.transferring)?,
            idle: flag(raw.idle)?,
            priorities: match raw.priorities {
                0 => Priorities::Unset,
                1 => Priorities::Pending,
                2 => Priorities::Confirmed,
                3 if raw.loss_epoch > 0 => Priorities::Surveyed,
                _ => return Err(NativeError::Protocol),
            },
            ingest: match raw.ingest {
                0 => Ingest::Idle,
                1 => Ingest::Pending,
                2 => Ingest::Rejected,
                _ => return Err(NativeError::Protocol),
            },
        })
    }
}

// Registration and active inspection use identical slot and piece limits.
pub(super) fn decode_files(
    piece_length: u32,
    file_count: u32,
    files: &[File],
) -> Result<Vec<TorrentFile>, NativeError> {
    let length = piece_length as usize;
    if file_count == 0 || !(BLOCK..=MAX_PIECE).contains(&length) || !length.is_multiple_of(BLOCK) {
        return Err(NativeError::Protocol);
    }
    files
        .get(..file_count as usize)
        .ok_or(NativeError::Protocol)?
        .iter()
        .map(|file| {
            Ok(TorrentFile {
                bytes: file.bytes,
                padding: flag(file.padding)?,
                enabled: flag(file.enabled)?,
            })
        })
        .collect()
}
