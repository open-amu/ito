//! A command changes intent exactly once. Writer observations are recorded independently.

use super::{Desired, Phase, Task, TransitionError};
use crate::{ControlVersion, TaskId};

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
        if self.execution().task != task {
            return Err(TransitionError::TaskMismatch);
        }
        if self.control_version != expected {
            return Err(TransitionError::VersionConflict {
                expected,
                actual: self.control_version,
            });
        }
        if self.desired() == Desired::Removed {
            return Err(TransitionError::AlreadyRemoved);
        }
        if self.desired() == desired {
            return Err(TransitionError::UnchangedIntent);
        }
        Ok(Self {
            phase: Phase::Claimed(desired),
            control_version: expected.next().ok_or(TransitionError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }
}
