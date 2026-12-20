use super::{CreateOutcome, Desired, Task, TransitionError};
use crate::{Attempt, Binding, BindingId, CreateAttempt, RejectionCode};

/// Known facts about the create action, independent of the desired state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Creation {
    /// Eligible for a fresh delivery number.
    Ready,
    /// Dispatch was authorized. Side effects may have started.
    Dispatching(Attempt),
    /// The result must be reconciled before any further create.
    Uncertain(Attempt),
    /// Creation succeeded, possibly after removal was accepted.
    Bound(Attempt, BindingId),
    /// Confirmed rejection without side effects. Retrying requires a new action.
    Rejected(Attempt, RejectionCode),
    /// Removal invalidated a pending or provably unexecuted create.
    Superseded,
    /// First conflicting results. [`Task::quarantined_writers`] also tracks
    /// later bindings while new dispatch remains blocked.
    Quarantined {
        /// Delivery to which both results belong.
        attempt: Attempt,
        /// The result accepted before the inconsistency was detected.
        recorded: CreateOutcome,
        /// The contradictory result. Neither result is safe to discard.
        observed: CreateOutcome,
    },
}

/// What must happen to a newly verified binding under the current intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingAction {
    /// Register this binding as the current writer.
    Keep(BindingId),
    /// Register this late binding and arrange to stop it in the same commit.
    Stop(BindingId),
}

impl Task {
    /// Highest delivery number used, retained even after proof of non-execution.
    pub fn last_attempt(&self) -> Option<Attempt> {
        match self.creation {
            Creation::Ready | Creation::Superseded => self.last_unapplied.map(|(n, _)| n),
            Creation::Quarantined { attempt, .. } => Some(attempt),
            Creation::Dispatching(n)
            | Creation::Uncertain(n)
            | Creation::Bound(n, _)
            | Creation::Rejected(n, _) => Some(n),
        }
    }

    /// Advance the projection for dispatch while preserving the control version.
    pub fn dispatch(&self, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        self.check_execution(attempt.execution)?;
        if self.creation != Creation::Ready {
            return Err(TransitionError::NotReady);
        }
        if self
            .last_attempt()
            .is_some_and(|last| attempt.number.get() <= last.get())
        {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(Self {
            creation: Creation::Dispatching(attempt.number),
            last_unapplied: None,
            ..self.next_revision()?
        })
    }

    /// Record a lost response as a new revision without granting a new delivery.
    pub fn mark_uncertain(&self, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        self.check_execution(attempt.execution)?;
        if self.creation != Creation::Dispatching(attempt.number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(Self {
            creation: Creation::Uncertain(attempt.number),
            ..self.next_revision()?
        })
    }

    /// Accept evidence for an outstanding create, preserving the latest user intent.
    pub fn bind(&self, binding: Binding) -> Result<(Self, BindingAction), TransitionError> {
        self.check_pending(binding.attempt)?;
        let mut next = self.next_revision()?;
        next.creation = Creation::Bound(binding.attempt.number, binding.id);
        let action = match self.desired {
            Desired::Run => BindingAction::Keep(binding.id),
            Desired::Removed => BindingAction::Stop(binding.id),
        };
        Ok((next, action))
    }

    pub(super) fn check_pending(&self, attempt: CreateAttempt) -> Result<(), TransitionError> {
        self.check_execution(attempt.execution)?;
        let (Creation::Dispatching(number) | Creation::Uncertain(number)) = self.creation else {
            return Err(TransitionError::UnexpectedAttempt);
        };
        if attempt.number != number {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(())
    }
}
