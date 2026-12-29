//! A durable candidate requires a driver fence, a flush and a live claim.
//! A recorded completion describes that seal and never grants a read.

mod budget;
mod capture;
mod exit;
pub use capture::Periodic;
mod meter;
mod observe;
mod picker;
pub use picker::{PickerSample, VerifiedBytes};
mod progress;
pub use progress::{RecheckProgress, RecheckState};
mod recheck;
mod restart;
mod retirement;
pub use retirement::Retirements;
mod sharing;

use crate::{
    WorkerError,
    delivery::snapshot,
    scheduler::{Permit, Scheduler},
};
use budget::Workspace;
use ito_domain::{Binding, Selection, Task, TaskId};
use ito_engine::{
    PlanError,
    checkpoint::{plan_checkpoint, sample_task_capture},
};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointDriver, CheckpointStore, MeterBaseline},
    session::{DriverResolver, DriverSession},
    store::{Claim, History, StoreFailure, Write},
};
use meter::Flush;
use recheck::Cursor;

/// Host worker for a single in-process restart at a time. Borrow the same
/// profile scheduler as delivery. Keep this worker while polling a restart.
/// Dropping it releases its candidate set and budget, never the file claim.
/// The host serializes picker changes with capture and restart inspection.
pub struct Checkpoints<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    drivers: &'a R,
    scheduler: &'a Scheduler,
    clock: &'a dyn ito_ports::clock::MonotonicClock,
    cursor: Option<Cursor>,
    measurement: Option<progress::Measurement>,
}

impl<'a, S: CheckpointStore, R: DriverResolver + ?Sized> Checkpoints<'a, S, R> {
    /// Use only the current history and authenticated session registry.
    pub fn new(
        store: &'a S,
        history: History,
        drivers: &'a R,
        scheduler: &'a Scheduler,
        clock: &'a dyn ito_ports::clock::MonotonicClock,
    ) -> Self {
        Self {
            store,
            history,
            drivers,
            scheduler,
            clock,
            cursor: None,
            measurement: None,
        }
    }

    fn task(&self, task_id: TaskId) -> Result<Task, WorkerError> {
        let facts = snapshot(self.store, self.history, task_id)?;
        if facts.recovery_required {
            return Err(WorkerError::RecoveryRequired);
        }
        if facts.claim != Claim::held_by(&facts.task) {
            return Err(PlanError::OwnershipUnverified.into());
        }
        Ok(facts.task)
    }
}

impl<'a, S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'a, S, R>
{
    fn sample_tick(&self) -> Result<u64, StoreFailure> {
        // Zero is the counter origin, before the first observation.
        u64::try_from(self.clock.elapsed().as_millis())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(StoreFailure::OutOfRange)
    }

    fn selection(
        &self,
        task: &Task,
        binding: Binding,
        flush: bool,
    ) -> Result<(Permit, Selection), WorkerError> {
        let mut permit = self.scheduler.ordinary(size_of::<Task>())?;
        let choice = self.load_selection(&mut permit, task, binding, flush)?;
        Ok((permit, choice))
    }

    fn load_selection(
        &self,
        permit: &mut Permit,
        task: &Task,
        binding: Binding,
        flush: bool,
    ) -> Result<Selection, WorkerError> {
        let key = task.confirmed_selection().ok_or(StoreFailure::StalePlan)?;
        task.check_capture(binding, key, flush)
            .map_err(PlanError::from)?;
        let Workspace { choice, .. } = self.workspace(permit, task, budget::GroupRead::Current)?;
        if choice.key() != key {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(choice)
    }

    fn seal(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        choice: Selection,
        previous: Option<&Checkpoint>,
        flush: Flush,
    ) -> Result<Checkpoint, WorkerError> {
        let (actual, observed) = self.flushed(driver, task, binding, &choice, previous, flush)?;
        let plan = plan_checkpoint(task, choice, actual, observed, previous)?;
        let Some(plan) = plan else {
            if self.task(task.execution().task)? != *task {
                return Err(StoreFailure::StalePlan.into());
            }
            return previous.cloned().ok_or(StoreFailure::InvalidPlan.into());
        };
        let Write::Checkpoint(saved) = plan.write() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if task.rechecking() {
            let task_id = task.execution().task;
            self.store
                .metainfo_status(self.history, task_id)?
                .check_recheck(saved)
                .map_err(|_| WorkerError::MetainfoUnconfirmed(task_id))?;
        }
        let saved = saved.as_ref().clone();
        self.store.save_checkpoint(self.history, plan)?;
        Ok(saved)
    }
}
