//! Atomic write proposals. No proposal is a receipt or permission to call a driver.

mod failure;
mod plan;

use ito_domain::{
    Binding, BindingAction, BindingId, CreateAttempt, CreateOutcome, CreateRejection, Desired,
    Execution, NonExecution, OutputId, QuarantineAction, Removal, RequestId, Selection,
    SelectionKey, Task,
};

pub use crate::identity::{History, ProfileId, StoreEpoch};
pub use failure::StoreFailure;
pub use plan::{CommitPlan, WriteAuthority};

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
    /// A released tombstone can only contain a proven late writer. This
    /// never transfers the claim away from its current owner.
    pub fn released_output(self, task: &Task) -> bool {
        if !task.is_released() {
            return false;
        }
        match self {
            Self::Free(output) => output == task.download().output,
            Self::Held { output, owner } => {
                output == task.download().output && owner != task.execution()
            }
            Self::Unknown => false,
        }
    }

    /// Only an exact stop can cross the terminal release boundary.
    pub fn permits_control(self, task: &Task, binding: Binding) -> bool {
        if task.is_released() {
            self.released_output(task)
                && task.binding_action(binding) == Some(ito_domain::ControlEffect::Stop)
        } else {
            self == Self::held_by(task)
        }
    }

    /// The exact reservation required for a change to an existing task.
    pub fn held_by(task: &Task) -> Self {
        Self::Held {
            output: task.download().output,
            owner: task.execution(),
        }
    }
}

/// Proof that a choice could not have changed the effective payload set.
/// Each case requires a different check inside the storage transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionRejection {
    /// The matching driver action completed without side effects.
    NotApplied,
    /// The driver needs a verified pause before it can change this set.
    PauseRequired,
    /// The verified group no longer matches and no worker has a send grant.
    PinFailed,
}

/// Writes required in the same transaction as the task projection and its
/// revision event. Only a verified terminal release can drop a claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Write {
    /// Reserve the output and enqueue one pending create, saving receipt and event.
    Create(RequestId),
    /// Reserve the complete selection, store its fingerprint and queue control.
    Select(RequestId, Selection),
    /// Record a correlated effective priority vector with its selection key.
    SelectionConfirmed(Binding, SelectionKey),
    /// Retire this request without discarding its membership or receipt.
    SelectionRejected(Binding, SelectionKey, SelectionRejection),
    /// Revoke create eligibility and persist the pause request.
    Pause(RequestId),
    /// Advance run intent without resetting the current delivery.
    Resume(RequestId),
    /// Save the remove receipt and event, fulfilling the specified obligation atomically.
    Remove(RequestId, Removal),
    /// Record dispatch and its revision event. Wait for commit before invoking the driver.
    Dispatch(CreateAttempt),
    /// Mark the delivery uncertain, retain the reservation and renew its
    /// inventory. A lookup started before this revision cannot prove absence.
    Reconcile(CreateAttempt),
    /// Record the verified binding and event, queuing a stop when required.
    Bind(BindingAction),
    /// Persist a confirmed rejection and close any lookup for this attempt.
    Reject(CreateRejection),
    /// Save proof and retire the lookup. The next snapshot determines eligibility.
    NotApplied(NonExecution),
    /// Persist the conflict and all verified writers, retain the claim and
    /// commit the read-only inventory and any required stops together.
    Quarantine {
        /// Inventory and stop obligations for this attempt.
        action: QuarantineAction,
        /// This observation can differ from the first conflict kept in the
        /// snapshot. Its provenance determines which entry may commit it.
        observed: CreateOutcome,
    },
    /// Corroborate an older delivery's absence proof against durable history
    /// before recording the contradictory writer. Keep the newer action intact.
    HistoricalWriter(Binding, Desired),
    /// Freeze an inherited execution during backup activation only.
    RestoreHold,
    /// A complete profile survey accounted for inherited and lost writers.
    RestoreVerified,
    /// An authorized control was confirmed, possibly after intent changed.
    ObservedPause(Binding, bool),
    /// Retain a tombstone after independently verifying stop obligations.
    Release,
}

impl Write {
    /// Stops specified by this individual write. Adapters must use
    /// [`CommitPlan::stop_targets`] to also include earlier deliveries on removal.
    pub fn stop_targets(&self) -> &[BindingId] {
        match self {
            Self::Bind(BindingAction::Stop(id)) | Self::Remove(_, Removal::Stop(id)) => {
                core::slice::from_ref(id)
            }
            Self::Quarantine { action, .. } | Self::Remove(_, Removal::Quarantine(action)) => {
                action.stop_targets()
            }
            Self::HistoricalWriter(binding, Desired::Removed) => core::slice::from_ref(&binding.id),
            Self::HistoricalWriter(_, Desired::Run | Desired::Paused) => &[],
            Self::RestoreHold
            | Self::RestoreVerified
            | Self::Select(..)
            | Self::SelectionConfirmed(..)
            | Self::SelectionRejected(..)
            | Self::ObservedPause(..)
            | Self::Release
            | Self::Create(_)
            | Self::Pause(_)
            | Self::Resume(_)
            | Self::Remove(
                _,
                Removal::SupersedeCreate | Removal::Reconcile(_) | Removal::NoPendingCreate,
            )
            | Self::Dispatch(_)
            | Self::Reconcile(_)
            | Self::Bind(BindingAction::Keep(_))
            | Self::Reject(_)
            | Self::NotApplied(_) => &[],
        }
    }

    /// Lookup for this individual write. [`CommitPlan::reconciliation_keys`]
    /// adds any successor requiring a recheck. Do not claim a lookup while
    /// the corresponding call is still dispatching.
    pub fn reconciliation_key(&self) -> Option<CreateAttempt> {
        match self {
            Self::Remove(_, Removal::Reconcile(attempt)) | Self::Reconcile(attempt) => {
                Some(*attempt)
            }
            Self::Quarantine { action, .. } | Self::Remove(_, Removal::Quarantine(action)) => {
                Some(action.attempt)
            }
            Self::HistoricalWriter(binding, _) => Some(binding.attempt),
            Self::RestoreHold
            | Self::RestoreVerified
            | Self::Select(..)
            | Self::SelectionConfirmed(..)
            | Self::SelectionRejected(..)
            | Self::ObservedPause(..)
            | Self::Release
            | Self::Create(_)
            | Self::Pause(_)
            | Self::Resume(_)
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
