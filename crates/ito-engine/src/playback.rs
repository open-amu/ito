//! Bound the complete delivery and its native work before any reservation.
//! Never clip an oversized request or silently downgrade to unverified data.

use crate::PlanError;
use ito_domain::{ByteRange, FileSpan, PieceMap};

/// Maximum bytes retained for one reader, ready replies included.
pub const WINDOW_BYTES: u64 = 8 << 20;
/// Bound bookkeeping separately for unusually small pieces.
pub const WINDOW_PIECES: u64 = 1024;
/// Small pieces can be retained whole after a single verification pass.
pub const CACHE_BYTES: u64 = 4 << 20;
/// Largest logical piece supported by the managed disk bridge.
pub const PIECE_BYTES: u64 = ito_ports::checkpoint::MAX_PIECE_BYTES as u64;

/// Permanent size failures. Shrink a window or choose a backend that
/// supports the native piece size. Waiting for a free slot cannot help.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackLimit {
    /// The requested file range exceeds the per-reader delivery budget.
    WindowBytes,
    /// The range intersects too many distinct logical pieces.
    WindowPieces,
    /// One full native piece exceeds the bridge budget.
    PieceBytes,
    /// The native index would not fit in the bridge.
    PieceIndex,
}

/// File-local coordinates only. Full piece buffers may contain other files.
pub fn plan_range(file: FileSpan, offset: i64, length: i64) -> Result<PieceMap, PlanError> {
    let range = ByteRange::from_signed(offset, length)?;
    let map = PieceMap::new(file, range)?;
    let pieces = map.piece_indices();
    let limit = if range.length() > WINDOW_BYTES {
        PlaybackLimit::WindowBytes
    } else if pieces.end - pieces.start > WINDOW_PIECES {
        PlaybackLimit::WindowPieces
    } else if pieces.end > u64::from(u32::MAX) + 1 {
        PlaybackLimit::PieceIndex
    } else if map.slices().any(|cut| cut.piece_length() > PIECE_BYTES) {
        PlaybackLimit::PieceBytes
    } else {
        return Ok(map);
    };
    Err(PlanError::PlaybackLimit(limit))
}

#[cfg(test)]
mod tests;
