//! Restart inherits only the requested files. Possession, priority readback
//! and pause evidence must all be established by the new execution.

mod rebuild;
mod restart;
mod retirement;

use super::{Creation, Desired, SelectionStatus, Task};
use crate::{
    Binding, CheckpointSerial, DomainError, ExecutionId, Revision, SelectionKey, SelectionVersion,
};

/// The active execution owns its serials. An older execution can supply
/// recheck candidates, but never a serial or a possession claim here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum State {
    Empty,
    Inherited(ExecutionId),
    Retired,
    Sealed(CheckpointSerial),
}

impl Task {
    /// Last committed checkpoint in this execution. It is never a read grant.
    pub fn checkpoint_serial(&self) -> Option<CheckpointSerial> {
        match self.checkpoint {
            State::Empty | State::Retired | State::Inherited(_) => None,
            State::Sealed(serial) => Some(serial),
        }
    }

    /// The replacement writer cannot resume until its first selection has
    /// been rehashed. A rejected choice leaves the user free to change it.
    pub fn rechecking(&self) -> bool {
        matches!(self.checkpoint, State::Retired | State::Inherited(_))
            && self
                .selection()
                .is_some_and(|s| s.key().selection_version == SelectionVersion::INITIAL)
            && self.desired() != Desired::Removed
    }

    // A refused inherited choice unlocks reselection. Until a new choice
    // exists, Run still cannot lift the replacement's physical pause.
    pub(super) fn restart_requires_pause(&self) -> bool {
        matches!(self.checkpoint, State::Retired | State::Inherited(_))
            && (self.selection().is_none() || self.rechecking())
    }

    /// A flush requires observed quiescence. Restart can impose this pause
    /// independently of the user's intent to keep running.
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
            || (flush && self.writers.binding_paused(binding) != Some(true))
        {
            return Err(DomainError::NotReady);
        }
        Ok(())
    }

    /// A live writer can publish candidates without changing user intent.
    /// A pending pause or recheck must first reach physical quiescence.
    pub fn check_checkpoint(&self, binding: Binding, key: SelectionKey) -> Result<(), DomainError> {
        self.check_capture(
            binding,
            key,
            self.rechecking() || self.desired() == Desired::Paused,
        )
    }

    /// Seal a new observation. The serial cannot skip or wrap.
    pub fn checkpoint(
        &self,
        binding: Binding,
        key: SelectionKey,
        serial: CheckpointSerial,
    ) -> Result<Self, DomainError> {
        self.check_checkpoint(binding, key)?;
        if self
            .checkpoint_serial()
            .map_or(0, CheckpointSerial::get)
            .checked_add(1)
            != Some(serial.get())
        {
            return Err(DomainError::StaleSample);
        }
        Ok(Self {
            checkpoint: State::Sealed(serial),
            ..self.next_revision()?
        })
    }

    /// Count committed checkpoint events independently of retained copies.
    pub fn rebuild_checkpoint(mut self, serial: CheckpointSerial) -> Result<Self, DomainError> {
        if self.checkpoint_serial().is_some() || self.latest_selection().is_none() {
            return Err(DomainError::InvalidSelection);
        }
        self.revision = self
            .revision
            .get()
            .checked_add(serial.get())
            .and_then(Revision::new)
            .ok_or(DomainError::VersionExhausted)?;
        self.checkpoint = State::Sealed(serial);
        Ok(self)
    }
}
