//! A binding stays correlated with its original attempt, execution and backend session.

use core::num::NonZeroU8;

use crate::{Attempt, BindingId, ExecutionId, Generation, InstanceEpoch, InstanceId, TaskId};

/// A backend instance and the particular session it currently owns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Session {
    /// Stable configured instance.
    pub instance: InstanceId,
    /// Changes when the backend session is replaced.
    pub epoch: InstanceEpoch,
}

impl Session {
    /// Maximum simultaneous download sessions. A profile must still reserve
    /// each writer and acquire its own place in the process-wide native table.
    /// Read-only seeding has no writer registration.
    pub const MAX_DOWNLOADS: NonZeroU8 =
        NonZeroU8::new(include!("../../../limits/bt_session_slots.inc"))
            .expect("positive download session limit");
}

/// Ownership identity carried across dispatch and reconciliation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Execution {
    /// Task whose output is being managed.
    pub task: TaskId,
    /// Unique identity of this execution.
    pub id: ExecutionId,
    /// Ownership generation of the task.
    pub generation: Generation,
    /// Backend session selected for this execution.
    pub session: Session,
}

/// Correlation key of a specific delivery of the create action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreateAttempt {
    /// Execution authorized to create the binding.
    pub execution: Execution,
    /// Delivery number within this execution.
    pub number: Attempt,
}

/// A verified binding and the exact delivery that created it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    /// Correlation key verified against the backend inventory.
    pub attempt: CreateAttempt,
    /// Internal binding lifetime, including native ID reuse protection.
    pub id: BindingId,
}
