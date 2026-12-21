//! Restart inherits only the requested files. Possession, priority readback
//! and pause evidence must all be established by the new execution.

use super::{Creation, Desired, Phase, SelectionStatus, Task, Writers, selection::Head};
use crate::{
    Binding, CheckpointSerial, CreateAttempt, DomainError, Download, Generation, ManifestId,
    Revision, SelectionKey, SelectionVersion,
};

impl Task {
    /// Last committed checkpoint in this execution. It is never a read grant.
    pub fn checkpoint_serial(&self) -> Option<CheckpointSerial> {
        self.checkpoint
    }

    /// The replacement writer cannot resume until its first selection has
    /// been rehashed. A rejected choice leaves the user free to change it.
    pub fn rechecking(&self) -> bool {
        self.execution().generation != Generation::FIRST
            && self.checkpoint.is_none()
            && self
                .selection()
                .is_some_and(|s| s.key().selection_version == SelectionVersion::INITIAL)
            && self.desired() != Desired::Removed
    }

    /// A flush needs both pause intent and observed physical quiescence.
    pub fn check_capture(
        &self,
        binding: Binding,
        key: SelectionKey,
        flush: bool,
    ) -> Result<(), DomainError> {
        self.check_execution(binding.attempt.execution)?;
        if self.is_frozen()
            || self.desired() == Desired::Removed
            || self.creation() != Creation::Bound(binding.attempt.number, binding.id)
            || self.selection() != Some(SelectionStatus::Confirmed(key))
            || (flush
                && (self.desired() != Desired::Paused
                    || self.writers.binding_paused(binding) != Some(true)))
        {
            return Err(DomainError::NotReady);
        }
        Ok(())
    }

    /// Seal a new observation. The serial cannot skip or wrap.
    pub fn checkpoint(
        &self,
        binding: Binding,
        key: SelectionKey,
        serial: CheckpointSerial,
    ) -> Result<Self, DomainError> {
        self.check_capture(binding, key, true)?;
        if self
            .checkpoint
            .map_or(0, CheckpointSerial::get)
            .checked_add(1)
            != Some(serial.get())
        {
            return Err(DomainError::StaleSample);
        }
        Ok(Self {
            checkpoint: Some(serial),
            ..self.next_revision()?
        })
    }

    /// A restart is also the first create grant. Storage must prove
    /// exclusive custody, an intact checkpoint and a fresh execution ID.
    pub fn restart(
        &self,
        binding: Binding,
        key: SelectionKey,
        attempt: CreateAttempt,
    ) -> Result<Self, DomainError> {
        self.check_capture(binding, key, true)?;
        let old = self.execution();
        let new = attempt.execution;
        if self.checkpoint.is_none()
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
            checkpoint: None,
            ..self.next_revision()?
        })
    }

    /// A complete inventory must have returned the same paused replacement
    /// to Ready. Retrying advances the attempt, never the generation.
    pub fn retry_restart(&self) -> Result<(Self, CreateAttempt), DomainError> {
        if !self.rechecking()
            || self.desired() != Desired::Paused
            || self.is_frozen()
            || self.creation() != Creation::Ready
        {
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
    ) -> Result<Self, DomainError> {
        let owner = attempt.execution;
        if owner.generation == Generation::FIRST || revision.get() <= attempt.number.get() {
            return Err(DomainError::StaleExecution);
        }
        Ok(Self {
            writers: Writers::new(owner).dispatch(attempt.number)?,
            selection: Some(Head::restart(manifest_id)),
            phase: Phase::Claimed(Desired::Paused),
            revision,
            ..Self::new(owner.task, owner.id, owner.session, download)
        })
    }

    /// Count committed checkpoint events independently of retained copies.
    pub fn rebuild_checkpoint(mut self, serial: CheckpointSerial) -> Result<Self, DomainError> {
        if self.checkpoint.is_some() || self.latest_selection().is_none() {
            return Err(DomainError::InvalidSelection);
        }
        self.revision = self
            .revision
            .get()
            .checked_add(serial.get())
            .and_then(Revision::new)
            .ok_or(DomainError::VersionExhausted)?;
        self.checkpoint = Some(serial);
        Ok(self)
    }
}
