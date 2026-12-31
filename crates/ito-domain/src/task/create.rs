//! Intent authorizes dispatch. A verified binding can still arrive after removal.

use super::{CreateOutcome, Desired, DomainError, Recheck, Task};
use crate::{Attempt, Binding, BindingId, CreateAttempt, RejectionCode};

/// Public delivery projection. A pending create becomes superseded on removal.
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
    /// First conflicting results. [`Writers::quarantined`](super::Writers::quarantined) also tracks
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
    /// A paused check can use the same request again after proven
    /// non-execution. A lost grant alone never returns creation to Ready.
    /// Dispatch still requires a fresh attempt and a verified claim.
    pub fn is_dispatchable(&self) -> bool {
        if self.creation() != Creation::Ready
            || self.is_frozen()
            || (self.rechecking() && !self.needs_full_recheck())
        {
            return false;
        }
        match self.recheck() {
            Recheck::Idle => self.desired() == Desired::Run,
            Recheck::Retiring => false,
            Recheck::Queued => self.direct_playback().is_none(),
            Recheck::Scanning => self.needs_full_recheck(),
        }
    }

    /// Advance the projection for dispatch while preserving the control version.
    pub fn dispatch(&self, attempt: CreateAttempt) -> Result<Self, DomainError> {
        self.check_execution(attempt.execution)?;
        if !self.is_dispatchable() {
            return Err(DomainError::NotReady);
        }
        let mut next = self.with_writers(self.writers.dispatch(attempt.number)?)?;
        if self.recheck == Recheck::Queued {
            next.recheck = Recheck::Scanning;
            next.checkpoint = super::checkpoint::State::Retired(None);
        }
        next.selection = self.selection.map(super::selection::Head::dispatched);
        Ok(next)
    }

    /// Carry a choice that failed before any priority grant onto a new writer.
    /// Storage must recheck the exact refusal and member list at dispatch.
    /// No earlier readback or completion can follow it.
    pub fn dispatch_returned(
        &self,
        attempt: CreateAttempt,
        manifest: crate::ManifestId,
    ) -> Result<Self, DomainError> {
        if !self.needs_full_recheck()
            || self.last_attempt().is_some()
            || self.latest_selection().is_some()
        {
            return Err(DomainError::NotReady);
        }
        let mut next = self.dispatch(attempt)?;
        next.selection = Some(super::selection::Head::restart(manifest));
        Ok(next)
    }

    /// Record a lost response as a new revision without granting a new delivery.
    pub fn mark_uncertain(&self, attempt: CreateAttempt) -> Result<Self, DomainError> {
        self.check_execution(attempt.execution)?;
        self.with_writers(self.writers.mark_uncertain(attempt.number)?)
    }

    /// Accept evidence for an outstanding create, preserving the latest user intent.
    pub fn bind(&self, binding: Binding) -> Result<(Self, BindingAction), DomainError> {
        self.check_execution(binding.attempt.execution)?;
        let next = self.with_writers(self.writers.bind(binding.attempt.number, binding.id)?)?;
        let action = match self.desired() {
            Desired::Run | Desired::Paused => BindingAction::Keep(binding.id),
            Desired::Removed => BindingAction::Stop(binding.id),
        };
        Ok((next, action))
    }
}
