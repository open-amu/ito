//! A check can retire a live writer, use a sealed group directly or
//! require a fresh paused picker. None of these grants a download.

use super::{CreateOutcome, Creation, Desired, Phase, Task, checkpoint::State};
use crate::{Attempt, ControlVersion, DomainError, Generation, Revision, TaskId};

/// Outstanding work for the current control version. Only a new writer
/// dispatched for this request can finish it by sealing its full scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recheck {
    /// No explicit request. A restart can still require verification.
    Idle,
    /// Close the previous writer before inspecting or replacing its files.
    Retiring,
    /// Unsent. Acquire direct custody or dispatch a fresh paused picker.
    Queued,
    /// A new writer must read back its priorities and verify the full set.
    Scanning,
}

impl Task {
    /// Whether there is still an explicit request for this version.
    pub fn recheck_requested(&self) -> bool {
        self.recheck != Recheck::Idle
    }

    /// Stage including custody owed by a previous writer.
    pub fn recheck(&self) -> Recheck {
        self.recheck
    }

    // An ordinary delivery proven absent leaves its choice available.
    // A replacement with a checkpoint source needs its pinned retry.
    fn can_queue_recheck(&self) -> bool {
        match self.checkpoint {
            State::Empty => self.selection().is_some(),
            State::Retired(_) => true,
            State::Inherited(..) | State::Sealed { .. } => false,
        }
    }

    /// Request fresh evidence of the existing choice, even if a previous
    /// pin failed before dispatch. The store must verify that choice.
    pub fn request_recheck(
        &self,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<Self, DomainError> {
        self.check_command(task, expected)?;
        if self.recheck_requested() {
            return Err(DomainError::UnchangedIntent);
        }
        if self.is_frozen() {
            return Err(DomainError::NotReady);
        }
        let recheck = match self.creation() {
            Creation::Ready if self.can_queue_recheck() => Recheck::Queued,
            Creation::Bound(..) if self.latest_selection().is_some() => Recheck::Retiring,
            _ => return Err(DomainError::NotReady),
        };
        Ok(Self {
            recheck,
            control_version: expected.next().ok_or(DomainError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// Complete a read-only audit of the current inherited result.
    pub fn finish_recheck(&self) -> Result<Self, DomainError> {
        if self.recheck != Recheck::Queued || self.direct_playback().is_none() {
            return Err(DomainError::NotReady);
        }
        Ok(Self {
            recheck: Recheck::Idle,
            ..self.next_revision()?
        })
    }

    /// The caller proves exclusive replacement before accepting this
    /// change. A disappeared name alone never invalidates progress.
    pub fn replace_missing(&self) -> Result<Self, DomainError> {
        if self.recheck != Recheck::Queued
            || self.creation() != Creation::Ready
            || self.is_frozen()
            || self.last_attempt().is_some()
        {
            return Err(DomainError::NotReady);
        }
        Ok(Self {
            checkpoint: self.checkpoint.after_choice(),
            ..self.next_revision()?
        })
    }

    /// Rebuild a validated paused dispatch before replaying later intent.
    pub fn rebuild_paused_dispatch(mut self) -> Result<Self, DomainError> {
        if self.last_attempt().is_none() || self.desired() != Desired::Run {
            return Err(DomainError::InvalidIntentHistory);
        }
        self.phase = Phase::Claimed(Desired::Paused);
        if self.execution().generation == Generation::FIRST {
            self.checkpoint = State::Retired(None);
        }
        Ok(self)
    }

    /// Reapply the first-generation scan barrier independently of whether
    /// a later pause cancelled the request. The latest check attempt
    /// can precede the latest ordinary grant after proven non-execution.
    /// Other generations have a barrier through retirement or restart.
    pub fn rebuild_recheck(
        mut self,
        recheck: Recheck,
        check_attempt: Option<Attempt>,
        changes: u64,
    ) -> Result<Self, DomainError> {
        let invalid = DomainError::InvalidIntentHistory;
        if let Some(attempt) = check_attempt
            && attempt.get() > self.last_attempt().ok_or(invalid)?.get()
        {
            return Err(invalid);
        }
        if check_attempt.is_some()
            && self.execution().generation == Generation::FIRST
            && self.checkpoint == State::Empty
        {
            self.checkpoint = State::Retired(None);
        }
        if self.desired() == Desired::Removed && recheck != Recheck::Idle {
            return Err(invalid);
        }
        match recheck {
            Recheck::Idle => {}
            Recheck::Queued
                if self.can_queue_recheck()
                    && matches!(
                        self.creation(),
                        Creation::Ready
                            | Creation::Quarantined {
                                recorded: CreateOutcome::NotApplied(_),
                                ..
                            }
                    ) => {}
            Recheck::Retiring
                if matches!(
                    self.creation(),
                    Creation::Bound(..)
                        | Creation::Quarantined {
                            recorded: CreateOutcome::Bound(_),
                            ..
                        }
                ) => {}
            Recheck::Scanning
                if check_attempt.is_some()
                    && check_attempt == self.last_attempt()
                    && self.checkpoint_serial().is_none() => {}
            _ => return Err(invalid),
        }
        self.recheck = recheck;
        self.revision = self
            .revision
            .get()
            .checked_add(changes)
            .and_then(Revision::new)
            .ok_or(DomainError::VersionExhausted)?;
        Ok(self)
    }
}
