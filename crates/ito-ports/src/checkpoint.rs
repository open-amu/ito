//! A picker observation is scoped to one confirmed selection. A checkpoint
//! can suggest what to rehash, never what to publish or upload.

mod exit;
mod format;
mod meter;
mod retirement;
mod settlement;
mod store;
pub use exit::{ExitTarget, SessionExit, SessionRegistration};
pub use format::DriverFormat;
pub use meter::MeterBaseline;
pub use retirement::{RetirementPause, RetirementProof, RetirementStore, UnsealedWriter};
pub use settlement::SessionExitStore;
pub use store::{CheckpointStore, GroupSize};

use crate::{
    session::DriverSession,
    store::{History, StoreFailure},
};
use alloc::{sync::Arc, vec::Vec};
use ito_domain::{
    Binding, CheckpointSerial, Completion, DomainError, Selection, SelectionProgress, SharingStats,
};

/// One coherent readback of the driver's picker, excluding suspect pieces.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Capture {
    /// The producing driver's compatibility identifier.
    pub format: DriverFormat,
    /// One flag per piece, in manifest order, including boundary pieces.
    pub verified: Vec<bool>,
    /// Cumulative payload received over the current binding's network.
    pub downloaded_bytes: u64,
    /// Cumulative payload sent by this binding. Excludes protocol metadata.
    pub uploaded_bytes: u64,
    /// Cumulative milliseconds of proven upload eligibility on this binding.
    /// Count neither paused intervals nor sleep and other unobserved periods.
    pub active_ms: u64,
    /// At least one read failed verification. Do not enable sharing.
    pub needs_recheck: bool,
}

/// Result of replaying one checkpoint candidate into a fresh picker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recheck {
    /// Pump and inspect this same candidate again before advancing.
    Pending,
    /// The replacement picker independently verified the entire piece.
    Verified,
    /// Discard the claim. The piece still needs downloading.
    Missing,
}

/// Trusted original-session observations and bounded restart verification.
/// Losing the session invalidates any outstanding probe and its progress.
pub trait CheckpointDriver: DriverSession {
    /// Stable piece-numbering semantics for this session. A different
    /// historical format requires scanning the entire selected range.
    /// Live observations must always carry the format declared here.
    fn format(&self) -> &DriverFormat;

    /// Verify the installed selection and read the entire filtered picker.
    /// For durable capture require a fenced pause, flush and audit all pins.
    /// Retry Busy on a later turn, reload the binding on a stale observation.
    fn capture(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        flush: bool,
    ) -> Result<Capture, StoreFailure>;

    /// Fence outstanding disk writes, flush and audit the installed group
    /// without changing user intent or relying on a recorded pause. Return
    /// Busy if a consistent sample cannot be obtained on this turn.
    fn capture_running(
        &self,
        _history: History,
        _binding: Binding,
        _selection: &Selection,
    ) -> Result<Capture, StoreFailure> {
        Err(StoreFailure::Unavailable)
    }

    /// Recover the first index to scan after replacing a host worker.
    /// Return zero before any submission, the in-flight index while pending,
    /// or one past the last completed candidate, including a missing one.
    /// The position expires on transfer or reselection and grants no rights.
    fn restart_cursor(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<u32, StoreFailure>;

    /// Rehash one selected piece through the new binding's fixed handles.
    /// Submit in increasing order, before the first transfer. A repeated
    /// pending index only observes work already admitted. Retire on loss.
    /// If the original pins cannot be verified before submission, return
    /// the audit failure and retry the same candidate on the same binding.
    fn restart_piece(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        index: u32,
    ) -> Result<Recheck, StoreFailure>;
}

/// Maximum picker size in this format. Stored candidates occupy at most 128 KiB.
pub const MAX_PIECES: usize = 1 << 20;

/// A flushed binding-local candidate set. Compare the complete immutable
/// selection and all physical identities again before reuse.
///
/// ```
/// use ito_ports::checkpoint::Checkpoint;
/// fn count(snapshot: &Checkpoint) -> usize { snapshot.verified().len() }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::Checkpoint;
/// fn count(snapshot: &Checkpoint) -> usize { snapshot.verified().len() }
/// fn bypass(snapshot: &Checkpoint) -> usize { snapshot.capture.verified.len() }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    serial: CheckpointSerial,
    selection: Selection,
    capture: Arc<Capture>,
    baseline: MeterBaseline,
}

impl Checkpoint {
    /// Validate counters, original writer and bitmap shape. Invalid input
    /// requires fresh evidence, never resizing or truncating a picker.
    pub fn new(
        serial: CheckpointSerial,
        binding: Binding,
        selection: Selection,
        capture: Capture,
        baseline: MeterBaseline,
    ) -> Result<Self, StoreFailure> {
        let stats = baseline.stats();
        if capture.verified.len() > MAX_PIECES {
            return Err(StoreFailure::OutOfRange);
        }
        if selection.manifest().piece_count() != capture.verified.len() as u64
            || stats.last_sample().binding != binding
            || stats.last_sample().downloaded_bytes != capture.downloaded_bytes
            || stats.last_sample().uploaded_bytes != capture.uploaded_bytes
            || stats.active_counter_ms() != capture.active_ms
            || (capture.needs_recheck && capture.verified.iter().all(|v| *v))
        {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(Self {
            serial,
            selection,
            capture: Arc::new(capture),
            baseline,
        })
    }
    /// Monotonic sequence within this execution.
    pub fn serial(&self) -> CheckpointSerial {
        self.serial
    }
    /// Compatibility identifier supplied by the driver at capture time.
    pub fn format(&self) -> &DriverFormat {
        &self.capture.format
    }
    /// Original writer lifetime.
    pub fn binding(&self) -> Binding {
        self.stats().last_sample().binding
    }
    /// Exact confirmed layout and selected members.
    pub fn selection(&self) -> &Selection {
        &self.selection
    }
    /// Candidates for independent hash verification, in manifest order.
    pub fn verified(&self) -> &[bool] {
        &self.capture.verified
    }
    /// Derive the result from this seal's exact selection and filtered
    /// bitmap. The commit separately checks the binding and priority grant.
    pub fn completion(&self) -> Result<Completion, DomainError> {
        Ok(self.progress()?.completion())
    }
    /// Measure distinct selected pieces using this exact checkpoint.
    pub fn progress(&self) -> Result<SelectionProgress, DomainError> {
        let choice = self.selection();
        let manifest = choice.manifest();
        let selection_version = choice.selection_version();
        choice
            .confirm(manifest, selection_version, &choice.priorities(manifest)?)?
            .progress(choice.manifest_id(), selection_version, self.verified())
    }
    /// Previous suspect bytes forbid automatic sharing.
    pub fn needs_recheck(&self) -> bool {
        self.capture.needs_recheck
    }
    /// Cumulative traffic and the last observed binding baseline.
    pub fn stats(&self) -> &SharingStats {
        self.baseline.stats()
    }
    /// Handoff evidence. A subsequent resume invalidates a drained sample
    /// even before its reply has reached the store.
    pub fn baseline(&self) -> &MeterBaseline {
        &self.baseline
    }
    /// Whether repeating this observation would change any durable fact.
    pub fn matches(&self, selection: &Selection, capture: &Capture) -> bool {
        self.selection == *selection && self.capture.as_ref() == capture
    }
}
