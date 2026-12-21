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
        let prior = original.binding().attempt.execution;
        if prior.task != task.execution().task
            || prior.generation.get().checked_add(1) != Some(task.execution().generation.get())
            || task.latest_selection().map(|key| key.manifest_id)
                != Some(original.selection().manifest_id())
        {
            return Err(DomainError::StaleExecution);
        }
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
        if task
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
}
