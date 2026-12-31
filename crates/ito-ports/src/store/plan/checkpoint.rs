//! Checkpoint and restart authorities are not interchangeable. Only the
//! latter grants an external create call, after exclusive pin acquisition.

use super::{CommitPlan, Write};
use crate::checkpoint::{Checkpoint, ExitTarget, MAX_PIECES, SessionExit};
use ito_domain::{CreateAttempt, DomainError, Execution, RetirementCompletion, Task};

impl CommitPlan {
    /// Hand the whole claim to an unsent successor. This plan alone
    /// proves neither backend closure nor exclusive file custody.
    /// The transaction must reject a carried result on unsealed closure.
    pub fn retire(
        task: &Task,
        next: Execution,
        completion: RetirementCompletion,
    ) -> Result<Self, DomainError> {
        Ok(Self::update(
            task,
            task.retire(next, completion)?,
            Write::Retire(next),
        ))
    }

    /// The committing store must still check the caller, direct grant and
    /// intersection of the damaged piece with the granted file.
    pub fn invalidate_completion(task: &Task, piece_index: u32) -> Result<Self, DomainError> {
        if usize::try_from(piece_index).map_err(|_| DomainError::InvalidRange)? >= MAX_PIECES {
            return Err(DomainError::InvalidRange);
        }
        Ok(Self::update(
            task,
            task.invalidate_completion()?,
            Write::InvalidateCompletion(piece_index),
        ))
    }

    /// The owner must still hold the matching direct read grant.
    pub fn finish_recheck(task: &Task) -> Result<Self, DomainError> {
        Ok(Self::update(
            task,
            task.finish_recheck()?,
            Write::FinishRecheck,
        ))
    }

    /// Commit only after an exclusive audit of all selected identities.
    pub fn replace_missing(task: &Task) -> Result<Self, DomainError> {
        Ok(Self::update(
            task,
            task.replace_missing()?,
            Write::ReplaceMissing,
        ))
    }

    /// Seal the exact frozen candidate set in this task revision.
    pub fn checkpoint(task: &Task, checkpoint: Checkpoint) -> Result<Self, DomainError> {
        let next = task.checkpoint(
            checkpoint.binding(),
            checkpoint.selection().key(),
            checkpoint.serial(),
            checkpoint.progress()?,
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
        let next = task.restart(
            checkpoint.binding(),
            checkpoint.selection().key(),
            attempt,
            checkpoint.serial(),
        )?;
        Ok(Self::update(
            task,
            next,
            Write::Restart(attempt, checkpoint.serial()),
        ))
    }

    /// Propose release only for this proof's target. The adapter still
    /// checks history, custody and the exact unresolved inventory in SQL.
    pub fn release_after_exit(task: &Task, exit: &SessionExit) -> Result<Self, DomainError> {
        match exit.target() {
            ExitTarget::Bound(_) => Self::release(task),
            ExitTarget::Uncertain(attempt) => Ok(Self::update(
                task,
                task.release_after_exit(attempt)?,
                Write::Release,
            )),
        }
    }

    /// Grant only the last confirmed choice of the witnessed predecessor.
    /// The dedicated transaction verifies the same exit and both leases.
    pub fn restart_after_exit(
        task: &Task,
        checkpoint: &Checkpoint,
        attempt: CreateAttempt,
        exit: &SessionExit,
    ) -> Result<Self, DomainError> {
        if attempt.execution.session != exit.successor() {
            return Err(DomainError::StaleSample);
        }
        match exit.target() {
            ExitTarget::Bound(binding) => {
                if checkpoint.binding() != binding
                    || task
                        .checkpoint_serial()
                        .is_none_or(|s| s.get() < checkpoint.serial().get())
                {
                    return Err(DomainError::StaleSample);
                }
            }
            ExitTarget::Uncertain(old) => {
                task.check_execution(old.execution)?;
                if task.creation() != ito_domain::Creation::Uncertain(old.number) {
                    return Err(DomainError::UnexpectedAttempt);
                }
            }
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
