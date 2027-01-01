//! Immutable snapshot preconditions and atomic obligations shared by all plans.

mod authority;
mod checkpoint;
mod commands;
mod creation;
mod deletion;
mod export;
mod host;
mod metadata;
mod metainfo;
mod network;
mod selection;
mod session;
mod sharing;

pub use authority::WriteAuthority;
pub use export::ExportGuard;
pub use metadata::MetadataGuard;
pub use metainfo::MetainfoGuard;
pub use session::SessionGuard;

use super::{Claim, Write};
use ito_domain::{BindingId, CreateAttempt, Creation, Task};

/// A checked transition paired with the exact snapshot used to compute it.
///
/// Task plans (the default) must recheck the task and output claim together.
/// Profile plans use a different projection and authority type. They can never
/// enter a task transaction or manufacture an output claim.
/// Request uniqueness, scope and authorization also belong to that transaction.
/// Reload on a stale plan. Never substitute an action after validation.
///
/// ```
/// use ito_ports::store::{CommitPlan, Write};
/// fn check_write(plan: &mut CommitPlan, write: Write) {
///     assert_eq!(plan.write(), &write);
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::store::{CommitPlan, Write};
/// fn check_write(plan: &mut CommitPlan, write: Write) {
///     assert_eq!(plan.write(), &write);
///     plan.write = write;
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use = "a proposed change has no effect until committed"]
pub struct CommitPlan<Projection = Task, Effect = Write> {
    expected: Option<Projection>,
    next: Projection,
    write: Effect,
}

impl<Projection, Effect> CommitPlan<Projection, Effect> {
    fn update(current: &Projection, next: Projection, write: Effect) -> Self
    where
        Projection: Clone,
    {
        Self {
            expected: Some(current.clone()),
            next,
            write,
        }
    }

    /// Required prior snapshot, or absence for an initial create.
    pub fn expected(&self) -> Option<&Projection> {
        self.expected.as_ref()
    }

    /// Complete projection to store if all preconditions still hold.
    pub fn next(&self) -> &Projection {
        &self.next
    }

    /// Required atomic writes accompanying the projection.
    pub fn write(&self) -> &Effect {
        &self.write
    }
}

impl CommitPlan {
    /// Ensure these binding lifetimes have a stop in the same transaction.
    /// An existing or completed stop must not be queued again.
    pub fn stop_targets(&self) -> impl Iterator<Item = BindingId> + '_ {
        let older = match self.write {
            Write::Remove(..) => self.next.writers().historical(),
            Write::Create(..)
            | Write::Pause(_)
            | Write::Resume(_)
            | Write::Dispatch(_)
            | Write::Reconcile(_)
            | Write::Bind(_)
            | Write::Reject(_)
            | Write::NotApplied(_)
            | Write::Quarantine { .. }
            | Write::HistoricalWriter(..)
            | Write::Checkpoint(_)
            | Write::Sharing(..)
            | Write::Restart(..)
            | Write::Retire(_)
            | Write::Recheck(_)
            | Write::ConfigureSharing(..)
            | Write::FinishRecheck
            | Write::ReplaceMissing
            | Write::InvalidateCompletion(_)
            | Write::RestoreHold
            | Write::RestoreVerified
            | Write::Select(..)
            | Write::SelectionConfirmed(..)
            | Write::SelectionRejected(..)
            | Write::ObservedPause(..)
            | Write::Release => &[],
        };
        self.write
            .stop_targets()
            .iter()
            .copied()
            .chain(older.iter().map(|b| b.id))
    }

    /// A disproven absence also calls the latest delivery into question,
    /// including one returned to ready or superseded on similar evidence.
    /// An explicit driver rejection does not rely on an absence proof.
    pub fn reconciliation_keys(&self) -> impl Iterator<Item = CreateAttempt> + '_ {
        let latest = match self.write {
            Write::HistoricalWriter(..) => match self.next.creation() {
                Creation::Rejected(..) => None,
                Creation::Ready
                | Creation::Dispatching(_)
                | Creation::Uncertain(_)
                | Creation::Bound(..)
                | Creation::Superseded
                | Creation::Quarantined { .. } => {
                    self.next.last_attempt().map(|number| CreateAttempt {
                        execution: self.next.execution(),
                        number,
                    })
                }
            },
            Write::Create(..)
            | Write::Pause(_)
            | Write::Resume(_)
            | Write::Remove(..)
            | Write::Dispatch(_)
            | Write::Reconcile(_)
            | Write::Bind(_)
            | Write::Reject(_)
            | Write::NotApplied(_)
            | Write::Quarantine { .. }
            | Write::Checkpoint(_)
            | Write::Sharing(..)
            | Write::Restart(..)
            | Write::Retire(_)
            | Write::Recheck(_)
            | Write::ConfigureSharing(..)
            | Write::FinishRecheck
            | Write::ReplaceMissing
            | Write::InvalidateCompletion(_)
            | Write::RestoreHold
            | Write::RestoreVerified
            | Write::Select(..)
            | Write::SelectionConfirmed(..)
            | Write::SelectionRejected(..)
            | Write::ObservedPause(..)
            | Write::Release => None,
        };
        self.write.reconciliation_key().into_iter().chain(latest)
    }

    /// Required ownership of the output named by the proposed projection.
    pub fn expected_claim(&self) -> Claim {
        match &self.expected {
            None => Claim::Free(self.next.download().output),
            Some(task) => Claim::held_by(task),
        }
    }

    /// Compare every task fact, including dispatch state and attempt number.
    /// Matching versions alone do not establish execution identity or ownership.
    pub fn matches(&self, current: Option<&Task>, claim: Claim) -> bool {
        if self.expected() != current {
            return false;
        }
        if let Some(task) = current
            && task.is_released()
        {
            return matches!(
                self.write,
                Write::Quarantine { .. } | Write::HistoricalWriter(..)
            ) && self
                .next
                .writers()
                .bindings()
                .any(|writer| !task.writers().contains(writer))
                && claim.released_output(task);
        }
        self.expected_claim() == claim
    }
}
