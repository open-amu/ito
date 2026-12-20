//! Durable observations never override the most recent user command.

use super::{Creation, Desired, Task, TransitionError};
use crate::Revision;

impl Task {
    /// Last confirmed driver pause state, independent of desired intent.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// The removed task is a tombstone and no longer owns its output.
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Record the result of a previously authorized control. It may arrive
    /// after a newer command, including removal.
    pub fn observed_pause(&self, paused: bool) -> Result<Self, TransitionError> {
        if self.released || paused == self.paused || !self.has_writer() {
            return Err(TransitionError::NotReady);
        }
        Ok(Self {
            paused,
            ..self.next_revision()?
        })
    }

    fn has_writer(&self) -> bool {
        matches!(self.creation, Creation::Bound(..)) || !self.quarantined_writers().is_empty()
    }

    /// A candidate for release still requires a transactional check of the
    /// claim, outstanding effects and all child handle lifetimes.
    pub fn release(&self) -> Result<Self, TransitionError> {
        if self.released
            || self.desired != Desired::Removed
            || self.is_frozen()
            || !matches!(
                self.creation,
                Creation::Superseded | Creation::Rejected(..) | Creation::Bound(..)
            )
        {
            return Err(TransitionError::NotReady);
        }
        Ok(Self {
            released: true,
            ..self.next_revision()?
        })
    }

    /// Rebuild revision offsets since the latest dispatch without depending
    /// on prunable events. Each verified recovery contributes a hold and a
    /// verification. Pause/resume observations alternate, starting with pause.
    pub fn restore_progress(
        mut self,
        verified_cycles: u64,
        pause_changes: u64,
        released: bool,
    ) -> Result<Self, TransitionError> {
        if pause_changes > 0 && !self.has_writer() {
            return Err(TransitionError::NotReady);
        }
        self.revision = verified_cycles
            .checked_mul(2)
            .and_then(|offset| offset.checked_add(pause_changes))
            .and_then(|offset| offset.checked_add(self.revision.get()))
            .and_then(Revision::new)
            .ok_or(TransitionError::VersionExhausted)?;
        self.paused = pause_changes % 2 == 1;
        if !released {
            return Ok(self);
        }
        // A newly discovered writer can contradict evidence that previously
        // justified release. Replay the original release without granting it
        // again or taking a later owner's claim.
        if self.is_frozen()
            && !self.frozen_after_restore
            && self.desired == Desired::Removed
            && matches!(
                self.creation,
                Creation::Quarantined { .. }
                    | Creation::Superseded
                    | Creation::Rejected(..)
                    | Creation::Bound(..)
            )
        {
            return Ok(Self {
                released: true,
                ..self.next_revision()?
            });
        }
        self.release()
    }
}
