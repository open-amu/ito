//! A replacement must never assume its predecessor's progress. A second
//! crash before a new checkpoint keeps the original source of candidates.

use super::super::{Creation, Desired, Task, Writers, selection::Head};
use super::{SelectionStatus, State};
use crate::{
    Binding, CheckpointSerial, CreateAttempt, DomainError, SelectionKey, SelectionProgress,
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
        self.check_inherited_source(binding, key)
    }

    /// Match the immutable predecessor of an unanswered replacement.
    /// Storage must independently verify exit, the pinned group and serial.
    pub fn check_create_exit_source(
        &self,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(), DomainError> {
        if !self.rechecking()
            || self.is_frozen()
            || !matches!(self.creation(), Creation::Uncertain(_))
            || !matches!(self.selection(), Some(SelectionStatus::Pending(_)))
        {
            return Err(DomainError::NotReady);
        }
        self.check_inherited_source(binding, key)
    }

    fn check_inherited_source(
        &self,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(), DomainError> {
        let source = binding.attempt.execution;
        let owner = self.execution();
        if !matches!(self.checkpoint, State::Inherited(prior, _) if prior == source.id)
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
        serial: CheckpointSerial,
    ) -> Result<Self, DomainError> {
        let progress = if self.rechecking() {
            self.check_restart_source(binding, key)?;
            self.progress()
        } else {
            let head = self.checkpoint_serial().ok_or(DomainError::StaleSample)?;
            if serial.get() > head.get() {
                return Err(DomainError::StaleSample);
            }
            // Storage must prove custody. A pending pause is no obstacle
            // to reusing an existing seal from the dead writer.
            self.check_capture(binding, key, false)?;
            // An earlier intact copy can supply candidates after a damaged
            // head. The recorded result belongs only to that head.
            if serial == head {
                self.progress()
            } else {
                None
            }
        };
        self.replace_writer(binding, key, attempt, progress)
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
        if matches!(self.creation(), Creation::Uncertain(_)) {
            self.check_create_exit_source(binding, key)?;
            return self.replace_writer(binding, key, attempt, self.progress());
        }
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
        self.replace_writer(binding, key, attempt, None)
    }

    fn replace_writer(
        &self,
        binding: Binding,
        key: SelectionKey,
        attempt: CreateAttempt,
        progress: Option<SelectionProgress>,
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
            checkpoint: State::Inherited(binding.attempt.execution.id, progress),
            recheck: if self.recheck_requested() {
                super::super::Recheck::Scanning
            } else {
                super::super::Recheck::Idle
            },
            ..self.next_revision()?
        })
    }

    /// A complete inventory must have returned the same replacement
    /// to Ready. Retrying advances the attempt, never the generation.
    pub fn retry_restart(&self) -> Result<(Self, CreateAttempt), DomainError> {
        if !matches!(self.checkpoint, State::Inherited(..))
            || !self.rechecking()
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
}
