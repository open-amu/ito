//! Ordered profile shutdown. Persistent intent and claims outlive a host session.

mod proof;
pub use proof::ShutdownProof;

use core::time::Duration;

use crate::{
    checkpoint::CheckpointDriver,
    files::FileIdentity,
    store::{History, StoreFailure},
};
use ito_domain::Binding;

/// A driver's statement of session retirement. The host must still
/// independently prove exclusive custody of the corresponding group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoppedWriter {
    /// Database history that authorized the writer.
    pub history: History,
    /// Entire original writer lifetime, including its session epoch.
    pub binding: Binding,
}

/// Host-only teardown. Retries observe the original operation and cannot
/// restart transfer or alter the task's desired state.
pub trait ShutdownDriver: CheckpointDriver {
    /// Signal a temporary halt once. False means the fence is still pending.
    /// Once acknowledged, later polls for this binding must report the halt
    /// even during concurrent closure and receipt replay. A terminal failure
    /// takes precedence over an earlier acknowledgement.
    fn pause_for_shutdown(&self, history: History, binding: Binding) -> Result<bool, StoreFailure>;

    /// Retire a writer after its own pause or final file audit failed.
    /// Confirm the original binding only after joining and releasing every
    /// handle. Repeated calls poll that same fence. Unsupported drivers
    /// must refuse. Never return a shutdown receipt for this operation.
    fn retire_unsealed(&self, _: History, _: Binding) -> Result<Binding, StoreFailure> {
        Err(StoreFailure::Unauthorized)
    }

    /// Retire the session and all its handles after a successful flush.
    /// Return the same evidence on retry. Pending closure returns Busy.
    fn close_writer(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<StoppedWriter, StoreFailure>;
}

/// The host owns the driver sessions, streams and open file handles.
/// All steps must be idempotent. Never block in the first two steps.
/// A driver that cannot cooperate must leave shutdown incomplete.
pub trait ShutdownParticipant {
    /// Stop accepting new reads and cancel outstanding long polls.
    fn stop_reads(&self) -> Result<(), StoreFailure>;

    /// Request a temporary halt without changing long-term user intent.
    /// This must also signal blocked driver calls to return their evidence.
    fn pause_drivers(&self) -> Result<(), StoreFailure>;

    /// Collect checkpoints, verify quiescence and close handles and sessions.
    /// Return false by the deadline if any obligation cannot be confirmed.
    fn finish(&self, remaining: Duration) -> Result<bool, StoreFailure>;
}

/// Only the host may end this profile. A plain storage close or Drop
/// cannot certify that external handles have been retired.
pub trait ShutdownStore {
    /// Validate ownership before stopping admissions or touching drivers.
    fn check_history(&self, history: History) -> Result<(), StoreFailure>;

    /// Check every active managed binding and its root token in one
    /// snapshot before signalling any driver. An unresolved managed create
    /// requires reconciliation first. Success cannot replace the final
    /// writer transaction's independent check of the complete proof set.
    fn check_writers(
        &self,
        history: History,
        groups: &[(Binding, FileIdentity)],
    ) -> Result<(), StoreFailure>;

    /// Drain the writer and reader, seal the final watermark and close.
    /// Return false on drain timeout. Do not acknowledge a dirty shutdown.
    fn finish_shutdown(&self, history: History, remaining: Duration) -> Result<bool, StoreFailure> {
        self.finish_managed(history, &[], remaining)
    }

    /// Compare the exact active writer set and the last flushed revisions
    /// in the watermark transaction, while all group locks remain exclusive.
    fn finish_managed(
        &self,
        history: History,
        proofs: &[ShutdownProof<'_>],
        remaining: Duration,
    ) -> Result<bool, StoreFailure>;
}
