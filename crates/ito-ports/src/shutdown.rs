//! Ordered profile shutdown. Persistent intent and claims outlive a host session.

use core::time::Duration;

use crate::store::{History, StoreFailure};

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

    /// Drain the writer and reader, seal the final watermark and close.
    /// Return false on drain timeout. Do not acknowledge a dirty shutdown.
    fn finish_shutdown(&self, history: History, remaining: Duration) -> Result<bool, StoreFailure>;
}
