//! Count distinct selected pieces in the same logical address space as
//! rechecks. The filtered picker and traffic counters must share a sample.

use super::{Checkpoint, PlanError, WorkerError};
use ito_domain::{CheckpointSerial, FileProgress, SelectionProgress, SharingStats};
use std::sync::Arc;

/// Progress in whole logical pieces. Shared boundaries and any padding
/// in the same piece count once, and the final piece can be shorter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedBytes {
    /// Verified bytes, or bytes checked including misses during a recheck.
    pub bytes: u64,
    /// Selected bytes, or candidate bytes assigned to the recheck worker.
    pub wanted: u64,
}

impl From<SelectionProgress> for VerifiedBytes {
    fn from(progress: SelectionProgress) -> Self {
        Self {
            bytes: progress.verified_bytes(),
            wanted: progress.wanted_bytes(),
        }
    }
}

/// One filtered observation of the installed picker. Network totals carry
/// across bindings and exclude local submissions and verification reads.
/// These measurements grant no access to files.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PickerSample {
    /// Selection progress at observation time, which may differ from the last seal.
    pub progress: SelectionProgress,
    /// Per-file counts from the same bitmap, in selected ID order. The
    /// worker keeps only the selected rows after releasing the picker.
    pub files: Arc<[FileProgress]>,
    /// Last seal as of this observation. A later seal supersedes its byte count.
    pub serial: Option<CheckpointSerial>,
    /// Cumulative received payload. A lower bound after counter gaps.
    pub downloaded_bytes: u64,
    /// Cumulative sent payload. A lower bound after counter gaps.
    pub uploaded_bytes: u64,
    /// A read invalidated possession. The affected pieces are excluded.
    pub needs_recheck: bool,
}

impl PickerSample {
    pub(super) fn sealed(saved: Checkpoint) -> Result<Self, WorkerError> {
        Ok(Self::new(
            saved.progress().map_err(PlanError::from)?,
            saved
                .selection()
                .file_progress(Some(saved.verified()))
                .map_err(PlanError::from)?,
            Some(saved.serial()),
            saved.needs_recheck(),
            saved.stats(),
        ))
    }

    pub(super) fn new(
        progress: SelectionProgress,
        files: Arc<[FileProgress]>,
        serial: Option<CheckpointSerial>,
        needs_recheck: bool,
        stats: &SharingStats,
    ) -> Self {
        Self {
            progress,
            files,
            serial,
            downloaded_bytes: stats.downloaded_bytes(),
            uploaded_bytes: stats.uploaded_bytes(),
            needs_recheck,
        }
    }
}
