//! Route each write through the transaction that can establish its prerequisites.

use ito_domain::{CreateAttempt, CreateOutcome};

use super::{CommitPlan, Write};

/// The entry point used by the adapter. The adapter selects this from
/// the operation being performed, never from a caller-supplied plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteAuthority {
    /// A scoped user request, including its receipt and authorization checks.
    Acceptance,
    /// Dispatch, interrupted delivery, or a correlated driver notification.
    Delivery,
    /// A read-only lookup with a valid ticket for this exact attempt.
    Inventory,
    /// A reply to a pending control for this binding lifetime.
    ControlReply,
    /// Failure to pin a selection before any control sender acquired it.
    SelectionPreparation,
    /// Capture under a live paused writer and its current claims.
    Checkpoint,
    /// Host sharing policy or one grant against a newly sealed observation.
    Sharing,
    /// Fresh write lease and matching previous-generation checkpoint.
    Restart,
    /// Drained group and the old writer's verified shutdown or exit.
    Retirement,
    /// Revalidated direct grant for a piece of the original selected file.
    Playback,
    /// Successful audit under the current owner's grant.
    DirectRecheck,
    /// Exclusive drain and a newly pinned set of physical files.
    Replacement,
    /// The transaction activating a backup under a fresh store epoch.
    BackupActivation,
    /// Independent verification of the entire restored profile.
    RestoreSurvey,
    /// Transactional proof that every stop obligation has drained.
    Release,
}

impl Write {
    /// Whether this entry point can commit the write. The transaction must
    /// still verify its own evidence, the expected snapshot and the claim.
    pub fn authorized_by(&self, authority: WriteAuthority) -> bool {
        use WriteAuthority as A;

        match self {
            Self::Create(..)
            | Self::ConfigureSharing(..)
            | Self::Select(..)
            | Self::Pause(_)
            | Self::Resume(_)
            | Self::Remove(..) => authority == A::Acceptance,
            Self::Dispatch(_) | Self::Reconcile(_) => authority == A::Delivery,
            Self::Bind(_)
            | Self::Reject(_)
            | Self::HistoricalWriter(..)
            | Self::Quarantine {
                observed: CreateOutcome::Bound(_) | CreateOutcome::Rejected(_),
                ..
            } => {
                matches!(authority, A::Delivery | A::Inventory)
            }
            // A negative proof still requires its ticket when it conflicts
            // with a known writer instead of retiring an uncertain call.
            Self::NotApplied(_)
            | Self::Quarantine {
                observed: CreateOutcome::NotApplied(_),
                ..
            } => authority == A::Inventory,
            Self::SelectionRejected(_, _, crate::store::SelectionRejection::PinFailed) => {
                authority == A::SelectionPreparation
            }
            Self::SelectionRejected(
                _,
                _,
                crate::store::SelectionRejection::NotApplied
                | crate::store::SelectionRejection::PauseRequired,
            )
            | Self::SelectionConfirmed(..)
            | Self::ObservedPause(..) => authority == A::ControlReply,
            Self::Checkpoint(_) => authority == A::Checkpoint,
            Self::Sharing(..) => authority == A::Sharing,
            Self::Restart(..) => authority == A::Restart,
            Self::Retire(_) => authority == A::Retirement,
            Self::InvalidateCompletion(_) => authority == A::Playback,
            Self::Recheck(_) => authority == A::Acceptance,
            Self::FinishRecheck => authority == A::DirectRecheck,
            Self::ReplaceMissing => authority == A::Replacement,
            Self::RestoreHold => authority == A::BackupActivation,
            Self::RestoreVerified => authority == A::RestoreSurvey,
            Self::Release => authority == A::Release,
        }
    }
}

impl CommitPlan {
    /// The inventory key that could authorize this observation. A historical
    /// writer belongs to its original delivery even when this plan also
    /// schedules a new lookup for a more recent attempt.
    pub fn inventory_attempt(&self) -> Option<CreateAttempt> {
        if !self.write.authorized_by(WriteAuthority::Inventory) {
            return None;
        }
        if let Write::HistoricalWriter(binding, _) = self.write {
            return Some(binding.attempt);
        }
        let task = self.expected()?;
        Some(CreateAttempt {
            execution: task.execution(),
            number: task.last_attempt()?,
        })
    }
}
