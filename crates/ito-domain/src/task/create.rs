use super::{CreateOutcome, Desired, Download, Task, TransitionError};
use crate::{Attempt, Binding, BindingId, CreateAttempt, RejectionCode, Revision};

/// Known facts about the create action, independent of the desired state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Creation {
    /// Pending delivery. Dispatch additionally requires an unfrozen task.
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
    /// Register this binding without stopping it. This does not clear a freeze.
    Keep(BindingId),
    /// Register this late binding and arrange to stop it in the same commit.
    Stop(BindingId),
}

impl Task {
    /// Restore a persisted dispatch without replaying an unbounded retry history.
    ///
    /// The revision is the one recorded when this delivery was authorized.
    /// Earlier commands may have advanced it independently of attempts. A
    /// restored dispatch never grants permission to call the driver.
    pub fn restore_dispatch(
        download: Download,
        attempt: CreateAttempt,
        revision: Revision,
    ) -> Result<Self, TransitionError> {
        let owner = attempt.execution;
        let mut sent =
            Self::new(owner.task, owner.id, owner.session, download).dispatch(attempt)?;
        if revision.get() < sent.revision.get() {
            return Err(TransitionError::UnexpectedAttempt);
        }
        sent.revision = revision;
        Ok(sent)
    }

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
        if self.desired != Desired::Run || self.creation != Creation::Ready || self.is_frozen() {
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
        self.check_binding_lifetime(binding.id)?;
        let mut next = self.next_revision()?;
        next.creation = Creation::Bound(binding.attempt.number, binding.id);
        let action = match self.desired {
            Desired::Run | Desired::Paused => BindingAction::Keep(binding.id),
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
