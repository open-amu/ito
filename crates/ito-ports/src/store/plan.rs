use super::{Claim, Write};
use crate::service::{Assignment, Create, Remove};
use ito_domain::{
    Binding, BindingId, CreateAttempt, CreateOutcome, CreateRejection, Creation, NonExecution,
    Task, TransitionError,
};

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
    /// Initial projection, conditional on an unused task ID and free output.
    pub fn create(command: Create, assignment: Assignment) -> Self {
        Self {
            expected: None,
            next: Task::new(
                assignment.task,
                assignment.execution,
                assignment.session,
                command.download,
            ),
            write: Write::Create(command.request),
        }
    }

    /// Encode an authorized removal against the supplied snapshot.
    pub fn remove(current: &Task, command: Remove) -> Result<Self, TransitionError> {
        let (next, obligation) = current.remove(command.task, command.expected)?;
        Ok(Self::update(
            current,
            next,
            Write::Remove(command.request, obligation),
        ))
    }

    /// Encode the only eligible transition out of the ready state.
    pub fn dispatch(current: &Task, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.dispatch(attempt)?,
            Write::Dispatch(attempt),
        ))
    }

    /// Keep the attempt identity for a later read-only lookup.
    pub fn uncertain(current: &Task, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.mark_uncertain(attempt)?,
            Write::Reconcile(attempt),
        ))
    }

    /// Encode newly correlated evidence. A removed intent always requires a stop.
    pub fn bind(current: &Task, binding: Binding) -> Result<Self, TransitionError> {
        let (next, action) = current.bind(binding)?;
        Ok(Self::update(current, next, Write::Bind(action)))
    }

    /// Close a rejected action without scheduling another delivery.
    pub fn reject(current: &Task, rejection: CreateRejection) -> Result<Self, TransitionError> {
        let next = current.reject_create(rejection)?;
        Ok(Self::update(current, next, Write::Reject(rejection)))
    }

    /// Persist proof of non-execution together with the new action state.
    pub fn not_applied(current: &Task, evidence: NonExecution) -> Result<Self, TransitionError> {
        let next = current.confirm_non_execution(evidence)?;
        Ok(Self::update(current, next, Write::NotApplied(evidence)))
    }

    /// Persist the first conflict or any new writer discovered during quarantine.
    pub fn compare_create_outcome(
        current: &Task,
        attempt: CreateAttempt,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, TransitionError> {
        Ok(current
            .compare_create_outcome(attempt, observed)?
            .map(|(next, action)| Self::update(current, next, Write::Quarantine(action))))
    }

    /// Freeze an older writer without losing the latest attempt. The write
    /// transaction must verify that this delivery had proof of non-execution.
    pub fn historical_writer(
        current: &Task,
        binding: Binding,
    ) -> Result<Option<Self>, TransitionError> {
        Ok(current.historical_writer(binding)?.map(|next| {
            Self::update(
                current,
                next,
                Write::HistoricalWriter(binding, current.desired()),
            )
        }))
    }

    /// Freeze this execution exactly once, as part of activating a backup.
    /// The adapter must reject this write outside that transaction.
    pub fn restore_hold(current: &Task) -> Result<Option<Self>, TransitionError> {
        if current.frozen_after_restore() {
            return Ok(None);
        }
        Ok(Some(Self::update(
            current,
            current.freeze_after_restore()?,
            Write::RestoreHold,
        )))
    }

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
            Write::Remove(..) => self.next.historical_writers(),
            _ => &[],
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
        let latest = if matches!(self.write, Write::HistoricalWriter(..))
            && !matches!(self.next.creation(), Creation::Rejected(..))
        {
            self.next.last_attempt().map(|number| CreateAttempt {
                execution: self.next.execution(),
                number,
            })
        } else {
            None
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

    /// Compare every control fact, including dispatch state and attempt number.
    /// Matching versions alone do not establish execution identity or ownership.
    pub fn matches(&self, current: Option<&Task>, claim: Claim) -> bool {
        self.expected() == current && self.expected_claim() == claim
    }
}
