//! A replacement must never assume its predecessor's progress. A second
//! crash before a new checkpoint keeps the original source of candidates.

use super::super::{Creation, Desired, Phase, Task, Writers, selection::Head};
use super::{SelectionStatus, State};
use crate::{
    Binding, CreateAttempt, DomainError, Download, ExecutionId, Generation, ManifestId, Revision,
    SelectionKey,
};

impl Task {
    /// Repeated grants must use the same earlier execution. The store
    /// separately compares its exact sealed record and physical mapping.
    pub fn check_restart_source(
        &self,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(), DomainError> {
        if !self.rechecking() || self.is_frozen() {
            return Err(DomainError::NotReady);
        }
        // A fresh exclusive group can retire a known writer even if it
        // never acquired metadata. A missing create reply still requires
        // inventory before another execution may be granted.
        match self.creation() {
            Creation::Ready | Creation::Bound(..) => {}
            Creation::Dispatching(_)
            | Creation::Uncertain(_)
            | Creation::Rejected(..)
            | Creation::Superseded
            | Creation::Quarantined { .. } => {
                return Err(DomainError::NotReady);
            }
        }
        let source = binding.attempt.execution;
        let owner = self.execution();
        if self.checkpoint != State::Inherited(source.id)
            || source.task != owner.task
            || source.session.instance != owner.session.instance
            || source.session.epoch.get() >= owner.session.epoch.get()
            || source.generation.get() >= owner.generation.get()
            || self.latest_selection().map(|k| k.manifest_id) != Some(key.manifest_id)
        {
            return Err(DomainError::StaleExecution);
        }
        Ok(())
    }

    /// A restart is also the first create grant. Storage must prove
    /// exclusive custody, an intact checkpoint and a fresh execution ID.
    pub fn restart(
        &self,
        binding: Binding,
        key: SelectionKey,
        attempt: CreateAttempt,
    ) -> Result<Self, DomainError> {
        if self.rechecking() {
            self.check_restart_source(binding, key)?;
        } else {
            // The new grant reuses a prior seal, never a fresh observation.
            // A user pause may have reached the dead session without a reply.
            // Storage must still prove exclusive custody before any call.
            self.check_capture(binding, key, false)?;
            if self.checkpoint_serial().is_none() {
                return Err(DomainError::StaleExecution);
            }
        }
        self.replace_writer(binding, key, attempt)
    }

    /// An unanswered user change is not a confirmation. After an independent
    /// session exit proof, only the prior seal and its exact confirmed file
    /// set can supply candidates. Never relax the live capture barrier.
    pub fn restart_after_exit(
        &self,
        binding: Binding,
        key: SelectionKey,
        attempt: CreateAttempt,
    ) -> Result<Self, DomainError> {
        let Some(SelectionStatus::Pending(pending)) = self.selection() else {
            return Err(DomainError::NotReady);
        };
        self.check_execution(binding.attempt.execution)?;
        if self.is_frozen()
            || self.desired() == Desired::Removed
            || self.creation() != Creation::Bound(binding.attempt.number, binding.id)
            || self.checkpoint_serial().is_none()
            || self.confirmed_selection() != Some(key)
            || pending.manifest_id != key.manifest_id
            || pending.selection_version.get() <= key.selection_version.get()
        {
            return Err(DomainError::NotReady);
        }
        self.replace_writer(binding, key, attempt)
    }

    fn replace_writer(
        &self,
        binding: Binding,
        key: SelectionKey,
        attempt: CreateAttempt,
    ) -> Result<Self, DomainError> {
        let old = self.execution();
        let new = attempt.execution;
        if new.id == binding.attempt.execution.id
            || new.task != old.task
            || new.id == old.id
            || new.session.instance != old.session.instance
            || new.session.epoch.get() <= old.session.epoch.get()
            || old.generation.get().checked_add(1) != Some(new.generation.get())
            || attempt.number.get() != 1
        {
            return Err(DomainError::StaleExecution);
        }
        Ok(Self {
            writers: Writers::new(new).dispatch(attempt.number)?,
            selection: Some(Head::restart(key.manifest_id)),
            checkpoint: State::Inherited(binding.attempt.execution.id),
            ..self.next_revision()?
        })
    }

    /// A complete inventory must have returned the same replacement
    /// to Ready. Retrying advances the attempt, never the generation.
    pub fn retry_restart(&self) -> Result<(Self, CreateAttempt), DomainError> {
        if !self.rechecking() || self.is_frozen() || self.creation() != Creation::Ready {
            return Err(DomainError::NotReady);
        }
        let prior = self.last_attempt().ok_or(DomainError::UnexpectedAttempt)?;
        let number = prior
            .get()
            .checked_add(1)
            .and_then(crate::Attempt::new)
            .ok_or(DomainError::VersionExhausted)?;
        let task = self.with_writers(self.writers.dispatch(number)?)?;
        Ok((
            task,
            CreateAttempt {
                execution: self.execution(),
                number,
            },
        ))
    }

    /// Reconstruct the grant after checking its previous-generation link.
    /// The new selection version is local to the new execution.
    pub fn rebuild_restart(
        download: Download,
        attempt: CreateAttempt,
        revision: Revision,
        manifest_id: ManifestId,
        source: ExecutionId,
        intent: Desired,
    ) -> Result<Self, DomainError> {
        let owner = attempt.execution;
        if owner.generation == Generation::FIRST
            || source == owner.id
            || revision.get() <= attempt.number.get()
        {
            return Err(DomainError::StaleExecution);
        }
        if intent == Desired::Removed {
            return Err(DomainError::InvalidIntentHistory);
        }
        Ok(Self {
            writers: Writers::new(owner).dispatch(attempt.number)?,
            selection: Some(Head::restart(manifest_id)),
            phase: Phase::Claimed(intent),
            checkpoint: State::Inherited(source),
            revision,
            ..Self::new(owner.task, owner.id, owner.session, download)
        })
    }
}
