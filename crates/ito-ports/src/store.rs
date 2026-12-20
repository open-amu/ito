//! Atomic write proposals. No proposal is a receipt or permission to call a driver.

mod plan;

use ito_domain::{
    BindingAction, CreateAttempt, CreateRejection, Execution, NonExecution, OutputId, Removal,
    RequestId, Task,
};

pub use plan::CommitPlan;

/// Output ownership read in the same snapshot as the task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// No overlapping reservation was found for this specific output.
    Free(OutputId),
    /// The reservation belongs to one execution.
    Held {
        /// Managed container covered by the reservation.
        output: OutputId,
        /// Execution authorized to write.
        owner: Execution,
    },
    /// Ownership could not be verified.
    Unknown,
}

impl Claim {
    /// The exact reservation required for a change to an existing task.
    pub fn held_by(task: &Task) -> Self {
        Self::Held {
            output: task.download().output,
            owner: task.execution(),
        }
    }
}

/// Writes required in the same transaction as the task projection and its
/// revision event. No variant releases an output reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Write {
    /// Reserve the output and enqueue one pending create, saving receipt and event.
    Create(RequestId),
    /// Save the remove receipt and event, fulfilling the specified obligation atomically.
    Remove(RequestId, Removal),
    /// Record dispatch and its revision event. Wait for commit before invoking the driver.
    Dispatch(CreateAttempt),
    /// Mark the delivery uncertain, append its event and retain the reservation.
    Reconcile(CreateAttempt),
    /// Record the verified binding and event, queuing a stop when required.
    Bind(BindingAction),
    /// Persist a confirmed rejection and close any lookup for this attempt.
    Reject(CreateRejection),
    /// Save proof and retire the lookup. The next snapshot determines eligibility.
    NotApplied(NonExecution),
    /// Persist both outcomes from the quarantined snapshot, block delivery,
    /// retain the claim and upsert a read-only inventory for this attempt.
    Quarantine(CreateAttempt),
}

impl Write {
    /// Upsert one lookup per delivery. Removal and timeout can arrive in either
    /// order and must never enqueue two independent lookups for the same attempt.
    pub fn reconciliation_key(self) -> Option<CreateAttempt> {
        match self {
            Self::Remove(_, Removal::Reconcile(attempt))
            | Self::Reconcile(attempt)
            | Self::Quarantine(attempt) => Some(attempt),
            Self::Create(_)
            | Self::Remove(
                _,
                Removal::SupersedeCreate | Removal::Stop(_) | Removal::NoPendingCreate,
            )
            | Self::Dispatch(_)
            | Self::Bind(_)
            | Self::Reject(_)
            | Self::NotApplied(_) => None,
        }
    }
}
