//! An independent exit survey, an authenticated successor and custody of
//! the entire output are separate conditions. Losing one preserves the claim.

use super::{Checkpoints, DriverResolver, StoreFailure, Task, WorkerError};
use crate::delivery::snapshot;
use ito_domain::{CreateAttempt, Desired, DomainError, Session, TaskId};
use ito_engine::{PlanError, checkpoint::plan_restart_after_exit};
use ito_ports::{
    checkpoint::{SessionExit, SessionExitStore, SessionRegistration},
    files::{DrainLease, FileRoot, ManagedDriver, ManagedPayload, PayloadRoot},
    recovery::RecoverySurvey,
    store::{Claim, CommitPlan},
};

impl<S: SessionExitStore, R: DriverResolver<Driver: SessionRegistration> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Recover an unanswered restart or change after the host has independently proved
    /// the original in-process writer exited. Inherit only the previously
    /// confirmed files. Drive pause, selection and recheck as for restart.
    /// The successor must match the saved content as in [Self::restart].
    /// A mismatch consumes neither the exit proof nor the claim.
    /// Missing seals cannot grant a writer. After uncertainty inspect the
    /// resulting task and never repeat the old create or selection call.
    pub fn restart_after_exit<F: PayloadRoot>(
        &self,
        task_id: TaskId,
        session: Session,
        root: &F,
        survey: &dyn RecoverySurvey,
    ) -> Result<CreateAttempt, WorkerError>
    where
        R::Driver: ManagedDriver<F::WriteHandle> + super::CheckpointDriver,
        F::PayloadHandle: ManagedPayload,
    {
        let task = self.task(task_id)?;
        let mut permit = self.scheduler.ordinary(size_of::<Task>())?;
        let _admission = self.scheduler.begin_admission()?;
        let (exit, driver) = {
            let _turn = permit.driver_turn(session.instance)?;
            SessionExit::verify(self.history, &task, session, self.drivers, survey)?
        };
        if task.checkpoint_serial().is_none() && !task.rechecking() {
            return Err(WorkerError::CheckpointMissing(task_id));
        }
        let workspace = self.load_workspace(&mut permit, &task, || {
            self.store.exit_group(self.history, &task, &exit)
        })?;
        let saved = self
            .store
            .exit_checkpoint(self.history, &task, &exit)?
            .ok_or(WorkerError::CheckpointMissing(task_id))?;
        let fresh = self.store.next_execution(self.history)?;
        let plan = plan_restart_after_exit(&task, Claim::held_by(&task), &saved, fresh, &exit)?;
        let _turn = permit.driver_turn(session.instance)?;
        self.handoff(
            root,
            driver,
            workspace,
            plan,
            |plan, lease, pins, content_id| {
                exit.check_registration(driver)?;
                self.store
                    .restart_after_exit(self.history, plan, exit, lease, pins, content_id)
            },
        )
    }

    /// Settle a removed writer after process death without sending a stop to
    /// the replacement. No checkpoint or metadata is needed. No files are
    /// deleted. The urgent drain slot and group lock live through commit.
    /// A busy group or a tombstone returns false. On error keep the claim,
    /// reread the task and verify the process lifetime before retrying.
    pub fn release_after_exit<F: FileRoot>(
        &self,
        task_id: TaskId,
        session: Session,
        root: &F,
        survey: &dyn RecoverySurvey,
    ) -> Result<bool, WorkerError> {
        let permit = self.scheduler.urgent(size_of::<(TaskId, Session)>())?;
        let _admission = self.scheduler.begin_admission()?;
        let current = snapshot(self.store, self.history, task_id)?;
        if current.recovery_required || current.task.is_released() {
            return Ok(false);
        }
        if current.task.desired() != Desired::Removed {
            return Ok(false);
        }
        let _turn = permit.driver_turn(session.instance)?;
        let (exit, driver) =
            SessionExit::verify(self.history, &current.task, session, self.drivers, survey)?;
        let plan = match CommitPlan::release_after_exit(&current.task, &exit) {
            Ok(plan) => plan,
            Err(DomainError::NotReady) => return Ok(false),
            Err(other) => return Err(PlanError::from(other).into()),
        };
        let _slot = permit.file_drain()?;
        let manifest = self.store.manifest(self.history, task_id)?;
        let drain = match DrainLease::acquire(root, manifest) {
            Ok(lease) => lease,
            Err(StoreFailure::Busy) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        exit.check_registration(driver)?;
        Ok(self
            .store
            .release_after_exit(self.history, plan, exit, &drain)?)
    }
}
