//! Atomic write proposals. No proposal is a receipt or permission to call a driver.

mod claim;
mod failure;
mod plan;

use ito_domain::{
    Binding, BindingAction, BindingId, CreateAttempt, CreateOutcome, CreateRejection, Desired,
    NonExecution, QuarantineAction, Removal, RequestId, Selection, SelectionKey,
};

pub use crate::identity::{History, ProfileId, StoreEpoch};
pub use claim::Claim;
pub use failure::StoreFailure;
pub use plan::{
    CommitPlan, ExportGuard, MetadataGuard, MetainfoGuard, SessionGuard, WriteAuthority,
};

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
    Create(
        RequestId,
        Option<alloc::boxed::Box<crate::files::InitialSelection>>,
    ),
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
    /// Save a flushed picker and its cumulative baseline with a new revision.
    Checkpoint(alloc::sync::Arc<crate::checkpoint::Checkpoint>),
    /// Record a host policy or grant one setting under this checkpoint.
    Sharing(
        alloc::sync::Arc<crate::checkpoint::Checkpoint>,
        crate::sharing::SharingDirective,
    ),
    /// Hand off the paused execution and grant the fresh writer once.
    Restart(CreateAttempt, ito_domain::CheckpointSerial),
    /// Replace the execution after proven closure, retaining all claims.
    Retire(ito_domain::Execution),
    /// A direct read contradicted the inherited coverage of this piece.
    InvalidateCompletion(u32),
    /// Request a fresh audit under a scoped receipt.
    Recheck(RequestId),
    /// Update the requested policy and its receipt, without authorizing a send.
    ConfigureSharing(RequestId, crate::sharing::SharingIntent),
    /// Every selected piece passed a direct audit.
    FinishRecheck,
    /// A drained group acquired new physical identities for missing files.
    ReplaceMissing,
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
            Self::Checkpoint(_)
            | Self::Sharing(..)
            | Self::Restart(..)
            | Self::Retire(_)
            | Self::Recheck(_)
            | Self::ConfigureSharing(..)
            | Self::FinishRecheck
            | Self::ReplaceMissing
            | Self::InvalidateCompletion(_)
            | Self::RestoreHold
            | Self::RestoreVerified
            | Self::Select(..)
            | Self::SelectionConfirmed(..)
            | Self::SelectionRejected(..)
            | Self::ObservedPause(..)
            | Self::Release
            | Self::Create(..)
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
            Self::Checkpoint(_)
            | Self::Sharing(..)
            | Self::Restart(..)
            | Self::Retire(_)
            | Self::Recheck(_)
            | Self::ConfigureSharing(..)
            | Self::FinishRecheck
            | Self::ReplaceMissing
            | Self::InvalidateCompletion(_)
            | Self::RestoreHold
            | Self::RestoreVerified
            | Self::Select(..)
            | Self::SelectionConfirmed(..)
            | Self::SelectionRejected(..)
            | Self::ObservedPause(..)
            | Self::Release
            | Self::Create(..)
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
