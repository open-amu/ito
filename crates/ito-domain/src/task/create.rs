use super::{Desired, Task, TransitionError};
use crate::{Attempt, Binding, BindingId, CreateAttempt};

/// Known facts about the create action, independent of the desired state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Creation {
    /// Eligible for its first dispatch.
    Ready,
    /// Dispatch was authorized. Side effects may have started.
    Dispatching(Attempt),
    /// The result must be reconciled before any further create.
    Uncertain(Attempt),
    /// Creation succeeded, possibly after removal was accepted.
    Bound(Attempt, BindingId),
    /// Removal invalidated a create that had never been dispatched.
    Superseded,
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
    /// Mark the create as dispatched. This is outbox bookkeeping only.
    /// A stale snapshot must be rejected at commit even if both versions match.
    pub fn dispatch(&self, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        self.check_execution(attempt.execution)?;
        if self.creation != Creation::Ready {
            return Err(TransitionError::NotReady);
        }
        Ok(Self {
            creation: Creation::Dispatching(attempt.number),
            ..self.clone()
        })
    }

    /// Record a lost response without granting a new delivery.
    pub fn mark_uncertain(&self, attempt: CreateAttempt) -> Result<Self, TransitionError> {
        self.check_execution(attempt.execution)?;
        if self.creation != Creation::Dispatching(attempt.number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(Self {
            creation: Creation::Uncertain(attempt.number),
            ..self.clone()
        })
    }

    /// Accept evidence for an outstanding create, preserving the latest user intent.
    pub fn bind(&self, binding: Binding) -> Result<(Self, BindingAction), TransitionError> {
        self.check_execution(binding.attempt.execution)?;
        let (Creation::Dispatching(number) | Creation::Uncertain(number)) = self.creation else {
            return Err(TransitionError::UnexpectedAttempt);
        };
        if binding.attempt.number != number {
            return Err(TransitionError::UnexpectedAttempt);
        }
        let mut next = self.next_revision()?;
        next.creation = Creation::Bound(number, binding.id);
        let action = match self.desired {
            Desired::Run => BindingAction::Keep(binding.id),
            Desired::Removed => BindingAction::Stop(binding.id),
        };
        Ok((next, action))
    }
}
