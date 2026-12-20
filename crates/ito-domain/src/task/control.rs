//! A command changes intent exactly once. Only driver evidence can confirm its effect.

use super::{Desired, Task, TransitionError};
use crate::{ControlVersion, Revision, TaskId};

impl Task {
    /// Revoke pending create eligibility while keeping the delivery history.
    pub fn pause(&self, task: TaskId, expected: ControlVersion) -> Result<Self, TransitionError> {
        self.change_intent(task, expected, Desired::Paused)
    }

    /// Request progress. An outstanding delivery or recovery hold still blocks creation.
    pub fn resume(&self, task: TaskId, expected: ControlVersion) -> Result<Self, TransitionError> {
        self.change_intent(task, expected, Desired::Run)
    }

    pub(super) fn change_intent(
        &self,
        task: TaskId,
        expected: ControlVersion,
        desired: Desired,
    ) -> Result<Self, TransitionError> {
        if self.execution.task != task {
            return Err(TransitionError::TaskMismatch);
        }
        if self.control_version != expected {
            return Err(TransitionError::VersionConflict {
                expected,
                actual: self.control_version,
            });
        }
        if self.desired == Desired::Removed {
            return Err(TransitionError::AlreadyRemoved);
        }
        if self.desired == desired {
            return Err(TransitionError::UnchangedIntent);
        }
        Ok(Self {
            desired,
            control_version: expected.next().ok_or(TransitionError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// Restore intent after reconstructing delivery facts. The last dispatch
    /// revision already includes all user commands through `at_dispatch`.
    /// With no dispatch, pass the initial version. Event retention need not
    /// preserve a potentially unbounded series of pause/resume commands.
    pub fn restore_control(
        mut self,
        at_dispatch: ControlVersion,
        current: ControlVersion,
        desired: Desired,
    ) -> Result<Self, TransitionError> {
        let invalid = TransitionError::InvalidControlHistory;
        // Every accepted pause is followed by a resume before the next
        // create dispatch. A paused control version cannot be its baseline.
        if self.control_version != ControlVersion::INITIAL
            || at_dispatch.get().is_multiple_of(2)
            || (self.last_attempt().is_none() && at_dispatch != ControlVersion::INITIAL)
            || at_dispatch.get() > self.revision.get()
        {
            return Err(invalid);
        }
        // Only a running task can dispatch. Subsequent pause and resume
        // commands alternate. Apply terminal removal via its normal rules.
        let live_version = current.get() - u64::from(desired == Desired::Removed);
        let changes = live_version.checked_sub(at_dispatch.get()).ok_or(invalid)?;
        self.control_version = ControlVersion::new(live_version).ok_or(invalid)?;
        self.revision = self
            .revision
            .get()
            .checked_add(changes)
            .and_then(Revision::new)
            .ok_or(TransitionError::VersionExhausted)?;
        if !changes.is_multiple_of(2) {
            self.desired = Desired::Paused;
        }
        if desired == Desired::Removed {
            return Ok(self.remove(self.execution.task, self.control_version)?.0);
        }
        if self.desired != desired {
            return Err(invalid);
        }
        Ok(self)
    }
}
