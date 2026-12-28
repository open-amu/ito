//! Count distinct selected pieces in the same logical address space as
//! rechecks. The filtered picker and traffic counters must share a sample.

use super::{Checkpoint, PlanError, Selection, StoreFailure, WorkerError};
use ito_domain::{Completion, SharingStats};
use ito_engine::checkpoint::plan_full_recheck;

/// Progress in whole logical pieces. Shared boundaries and any padding
/// in the same piece count once, and the final piece can be shorter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedBytes {
    /// Verified bytes, or bytes checked including misses during a recheck.
    pub bytes: u64,
    /// Selected bytes, or candidate bytes assigned to the recheck worker.
    pub wanted: u64,
}

/// One filtered observation of the installed picker. Network totals carry
/// across bindings and exclude local submissions and verification reads.
/// These measurements grant no access to files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PickerSample {
    /// Completion of this observation, which may differ from the last seal.
    pub completion: Completion,
    /// Coverage of the selected pieces only.
    pub verified: VerifiedBytes,
    /// Cumulative received payload. A lower bound after counter gaps.
    pub downloaded_bytes: u64,
    /// Cumulative sent payload. A lower bound after counter gaps.
    pub uploaded_bytes: u64,
    /// A read invalidated possession. The affected pieces are excluded.
    pub needs_recheck: bool,
}

impl PickerSample {
    pub(super) fn sealed(saved: Checkpoint) -> Result<Self, WorkerError> {
        Self::new(
            saved.completion().map_err(PlanError::from)?,
            saved.selection(),
            saved.verified(),
            saved.needs_recheck(),
            saved.stats(),
        )
    }

    pub(super) fn new(
        completion: Completion,
        choice: &Selection,
        verified: &[bool],
        needs_recheck: bool,
        stats: &SharingStats,
    ) -> Result<Self, WorkerError> {
        let mut selected = plan_full_recheck(choice)?;
        let wanted = total(choice, &selected, 0)?;
        let bytes = if completion.wanted_complete() {
            wanted
        } else {
            for (bit, present) in selected.iter_mut().zip(verified) {
                *bit &= *present;
            }
            total(choice, &selected, 0)?
        };
        Ok(Self {
            completion,
            verified: VerifiedBytes { bytes, wanted },
            downloaded_bytes: stats.downloaded_bytes(),
            uploaded_bytes: stats.uploaded_bytes(),
            needs_recheck,
        })
    }
}

// Keep a possibly short final piece separate. Multiplying its nominal
// width by the full piece count could overflow even for a valid layout.
pub(super) fn total(
    choice: &Selection,
    pieces: &[bool],
    start: usize,
) -> Result<u64, StoreFailure> {
    let Some((last, rest)) = pieces[start..].split_last() else {
        return Ok(0);
    };
    let tail = if *last {
        let index = u32::try_from(pieces.len() - 1).map_err(|_| StoreFailure::OutOfRange)?;
        logical_bytes(choice, index)?
    } else {
        0
    };
    let count = rest.iter().filter(|&&bit| bit).count() as u64;
    count
        .checked_mul(choice.manifest().piece_length())
        .and_then(|bytes| bytes.checked_add(tail))
        .ok_or(StoreFailure::OutOfRange)
}

// Every candidate is checked as one logical piece, including bytes from
// adjacent files and padding. Only the last piece may be shorter.
pub(super) fn logical_bytes(choice: &Selection, piece: u32) -> Result<u64, StoreFailure> {
    let layout = choice.manifest();
    let width = layout.piece_length();
    let offset = u64::from(piece)
        .checked_mul(width)
        .ok_or(StoreFailure::OutOfRange)?;
    layout
        .total_bytes()
        .checked_sub(offset)
        .filter(|remaining| *remaining > 0)
        .map(|remaining| remaining.min(width))
        .ok_or(StoreFailure::OutOfRange)
}
