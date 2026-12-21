//! Immutable snapshot preconditions and atomic obligations shared by all plans.

mod authority;
mod checkpoint;
mod commands;
mod creation;
mod host;
mod selection;
mod sharing;

use ito_domain::{BindingId, CreateAttempt, Creation, Task};

use super::{Claim, Write};

pub use authority::WriteAuthority;

/// A checked transition paired with the exact snapshot used to compute it.
///
/// Storage must recheck both the snapshot and the claim in the write transaction.
/// Request uniqueness, scope and authorization also belong to that transaction.
/// Discard a stale plan and load fresh facts. Never apply it unconditionally.
///
/// The storage adapter cannot substitute a different action after validation.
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
pub struct CommitPlan {
    expected: Option<Task>,
    next: Task,
    write: Write,
}

impl CommitPlan {
    fn update(current: &Task, next: Task, write: Write) -> Self {
        Self {
            expected: Some(current.clone()),
            next,
            write,
        }
    }

    /// Required prior snapshot, or absence for an initial create.
    pub fn expected(&self) -> Option<&Task> {
        self.expected.as_ref()
    }

    /// Task and delivery facts to store if all preconditions still hold.
    pub fn next(&self) -> &Task {
        &self.next
    }

    /// Required atomic writes accompanying the projection.
    pub fn write(&self) -> &Write {
        &self.write
    }

    /// Ensure these binding lifetimes have a stop in the same transaction.
    /// An existing or completed stop must not be queued again.
    pub fn stop_targets(&self) -> impl Iterator<Item = BindingId> + '_ {
        let older = match self.write {
            Write::Remove(..) => self.next.writers().historical(),
            Write::Create(_)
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
            Write::Create(_)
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
