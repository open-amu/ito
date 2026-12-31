//! A command changes intent exactly once. Writer observations are recorded independently.

use super::{Desired, DomainError, Phase, Task};
use crate::{ControlVersion, TaskId};

impl Task {
    /// Advance the command ordering for a changed sharing policy. The
    /// store checks the previous policy independently of the writer grant.
    pub fn configure_sharing(
        &self,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<Self, DomainError> {
        self.check_command(task, expected)?;
        if self.recheck_requested() {
            return Err(DomainError::NotReady);
        }
        Ok(Self {
            control_version: expected.next().ok_or(DomainError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// Revoke pending create eligibility while keeping the delivery history.
    pub fn pause(&self, task: TaskId, expected: ControlVersion) -> Result<Self, DomainError> {
        self.change_intent(task, expected, Desired::Paused)
    }

    /// Request progress. An outstanding delivery or recovery hold still blocks creation.
    pub fn resume(&self, task: TaskId, expected: ControlVersion) -> Result<Self, DomainError> {
        self.change_intent(task, expected, Desired::Run)
    }

    pub(super) fn change_intent(
        &self,
        task: TaskId,
        expected: ControlVersion,
        desired: Desired,
    ) -> Result<Self, DomainError> {
        self.check_command(task, expected)?;
        if desired == Desired::Run
            && self.rechecking()
            && !(self.needs_full_recheck() && self.creation() == super::Creation::Ready)
        {
            return Err(DomainError::NotReady);
        }
        if self.desired() == desired && !(desired == Desired::Paused && self.recheck_requested()) {
            return Err(DomainError::UnchangedIntent);
        }
        Ok(Self {
            phase: Phase::Claimed(desired),
            recheck: super::Recheck::Idle,
            control_version: expected.next().ok_or(DomainError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// Reject a command for a different task, an obsolete version or a
    /// removed task before waiting for a writer. Resolve replay first.
    /// The transition and the committing store still check the snapshot.
    pub fn check_command(&self, task: TaskId, expected: ControlVersion) -> Result<(), DomainError> {
        if self.execution().task != task {
            return Err(DomainError::TaskMismatch);
        }
        if self.control_version != expected {
            return Err(DomainError::VersionConflict {
                expected,
                actual: self.control_version,
            });
        }
        if self.desired() == Desired::Removed {
            return Err(DomainError::AlreadyRemoved);
        }
        Ok(())
    }
}
