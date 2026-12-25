//! Checkpoint and restart authorities are not interchangeable. Only the
//! latter grants an external create call, after exclusive pin acquisition.

use super::{CommitPlan, Write};
use crate::checkpoint::Checkpoint;
use ito_domain::{CreateAttempt, DomainError, Task};

impl CommitPlan {
    /// Seal the exact frozen candidate set in this task revision.
    pub fn checkpoint(task: &Task, checkpoint: Checkpoint) -> Result<Self, DomainError> {
        let next = task.checkpoint(
            checkpoint.binding(),
            checkpoint.selection().key(),
            checkpoint.serial(),
        )?;
        Ok(Self::update(
            task,
            next,
            Write::Checkpoint(checkpoint.into()),
        ))
    }

    /// Renew only a proven unexecuted grant. The adapter must verify the
    /// original restart edge and reacquire the complete physical group.
    pub fn retry_restart(task: &Task, original: &Checkpoint) -> Result<Self, DomainError> {
        let (next, attempt) = task.retry_restart()?;
        task.check_restart_source(original.binding(), original.selection().key())?;
        Ok(Self::update(
            task,
            next,
            Write::Restart(attempt, original.serial()),
        ))
    }

    /// Switch executions with no opportunity for another task to claim the
    /// files. The adapter must match the sealed serial under a fresh pin.
    pub fn restart(
        task: &Task,
        checkpoint: &Checkpoint,
        attempt: CreateAttempt,
    ) -> Result<Self, DomainError> {
        if !task.rechecking()
            && task
                .checkpoint_serial()
                .is_none_or(|s| s.get() < checkpoint.serial().get())
        {
            return Err(DomainError::StaleSample);
        }
        let next = task.restart(checkpoint.binding(), checkpoint.selection().key(), attempt)?;
        Ok(Self::update(
            task,
            next,
            Write::Restart(attempt, checkpoint.serial()),
        ))
    }

    /// Grant only the last confirmed choice of the witnessed predecessor.
    /// The dedicated transaction verifies the same exit and both leases.
    pub fn restart_after_exit(
        task: &Task,
        checkpoint: &Checkpoint,
        attempt: CreateAttempt,
        exit: &crate::checkpoint::SessionExit,
    ) -> Result<Self, DomainError> {
        if checkpoint.binding() != exit.binding()
            || attempt.execution.session != exit.successor()
            || task
                .checkpoint_serial()
                .is_none_or(|s| s.get() < checkpoint.serial().get())
        {
            return Err(DomainError::StaleSample);
        }
        let next =
            task.restart_after_exit(checkpoint.binding(), checkpoint.selection().key(), attempt)?;
        Ok(Self::update(
            task,
            next,
            Write::Restart(attempt, checkpoint.serial()),
        ))
    }
}
