//! SelectionProgress describes a seal. The new execution must independently
//! establish possession, priority readback and physical pause.

mod rebuild;
mod restart;
mod retirement;
pub use retirement::RetirementCompletion;

use super::{Creation, Desired, SelectionStatus, Task};
use crate::{
    Binding, CheckpointSerial, DomainError, ExecutionId, Revision, SelectionKey, SelectionProgress,
    SelectionVersion,
};

/// The active execution owns its serials. An older execution can supply
/// recheck candidates, but never a serial or a possession claim here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum State {
    Empty,
    Inherited(ExecutionId, Option<SelectionProgress>),
    Retired(Option<SelectionProgress>),
    Sealed {
        serial: CheckpointSerial,
        // Upgraded seals have neither a result nor its selection version.
        progress: Option<(SelectionProgress, SelectionVersion)>,
    },
}

impl State {
    // On a handoff the inherited default and the first explicit choice
    // can both have version one. Only a local seal has a stable version.
    pub(super) fn after_choice(self) -> Self {
        match self {
            Self::Empty | Self::Sealed { .. } => self,
            Self::Retired(_) => Self::Retired(None),
            Self::Inherited(source, _) => Self::Inherited(source, None),
        }
    }
}

impl Task {
    /// A writerless audit may use this unsent default only for a file
    /// completely covered by the effective seal. Its bitmap and current
    /// physical claims must be checked separately before hashing the file.
    pub fn inherited_coverage(&self) -> Option<SelectionKey> {
        if self.creation() != Creation::Ready
            || self.last_attempt().is_some()
            || !self.inherited_selection()
            || self.desired() == Desired::Removed
            || self.is_frozen()
            || self.progress().is_none()
        {
            return None;
        }
        self.latest_selection()
    }

    /// A whole-choice audit requires every selected piece. Incomplete
    /// selections still need a writer to honour a requested recheck.
    pub fn direct_playback(&self) -> Option<SelectionKey> {
        self.inherited_coverage().filter(|_| {
            self.completion()
                .is_some_and(crate::Completion::wanted_complete)
        })
    }

    /// Discard a contradicted observation once, retaining the default choice,
    /// its whole-selection recheck barrier and the user's original intent.
    pub fn invalidate_completion(&self) -> Result<Self, DomainError> {
        self.inherited_coverage().ok_or(DomainError::NotReady)?;
        // A selected empty file can be opened without a single verified
        // piece. It cannot be evidence of damage to any piece.
        if self
            .progress()
            .is_none_or(|saved| saved.verified_bytes() == 0)
        {
            return Err(DomainError::NotReady);
        }
        Ok(Self {
            checkpoint: State::Retired(None),
            recheck: super::Recheck::Idle,
            ..self.next_revision()?
        })
    }

    /// Last committed checkpoint in this execution. It is never a read grant.
    pub fn checkpoint_serial(&self) -> Option<CheckpointSerial> {
        match self.checkpoint {
            State::Empty | State::Retired(_) | State::Inherited(..) => None,
            State::Sealed { serial, .. } => Some(serial),
        }
    }

    /// Derive the completion verdict for admission and sharing.
    pub fn completion(&self) -> Option<crate::Completion> {
        self.progress().map(SelectionProgress::completion)
    }

    /// The last seal covering the current choice, including a predecessor's
    /// result across handoff. None means unknown. Never skip verification
    /// or authorize reads or sharing on this historical observation.
    pub fn progress(&self) -> Option<SelectionProgress> {
        let choice = self.selection()?.key();
        let (progress, selection) = self.recorded_progress()?;
        selection
            .is_none_or(|v| v == choice.selection_version)
            .then_some(progress)
    }

    /// Durable result including a superseded seal. Storage keeps its local
    /// version so a refused change can make the previous result visible.
    /// An inherited result has no version in the successor's namespace.
    pub fn recorded_progress(&self) -> Option<(SelectionProgress, Option<SelectionVersion>)> {
        match self.checkpoint {
            State::Empty => None,
            State::Retired(value) | State::Inherited(_, value) => Some((value?, None)),
            State::Sealed { progress, .. } => {
                let (value, selection) = progress?;
                Some((value, Some(selection)))
            }
        }
    }

    /// A successor must rehash its first effective choice before resuming.
    /// Refusals consume versions without verifying any bytes.
    pub fn rechecking(&self) -> bool {
        self.restart_requires_pause() && self.selection().is_some()
    }

    // A refused inherited choice unlocks reselection. Until a new choice
    // exists, Run still cannot lift the replacement's physical pause.
    pub(super) fn restart_requires_pause(&self) -> bool {
        matches!(self.checkpoint, State::Retired(_) | State::Inherited(..))
            && self.desired() != Desired::Removed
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
        progress: SelectionProgress,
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
            recheck: if self.recheck == super::Recheck::Scanning {
                super::Recheck::Idle
            } else {
                self.recheck
            },
            checkpoint: State::Sealed {
                serial,
                progress: Some((progress, key.selection_version)),
            },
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
        self.checkpoint = State::Sealed {
            serial,
            progress: None,
        };
        Ok(self)
    }
}
