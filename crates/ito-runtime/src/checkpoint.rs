//! A durable candidate requires a driver fence, a flush and a live claim.
//! Completion is a separate, transient observation, never a read grant.

mod budget;
mod capture;
pub use capture::Periodic;
mod observe;
mod progress;
pub use progress::{RecheckProgress, RecheckState};
mod recheck;
mod restart;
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
    checkpoint::{plan_checkpoint, sample_capture},
};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointDriver, CheckpointStore},
    session::{DriverResolver, DriverSession},
    store::{Claim, History, StoreFailure, Write},
};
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

impl<'a, S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'a, S, R>
{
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

    fn sample_tick(&self) -> Result<u64, StoreFailure> {
        // Zero is the counter origin, before the first observation.
        u64::try_from(self.clock.elapsed().as_millis())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(StoreFailure::OutOfRange)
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
        running: bool,
    ) -> Result<Checkpoint, WorkerError> {
        let actual = if running {
            driver.capture_running(self.history, binding, &choice)?
        } else {
            driver.capture(self.history, binding, &choice, true)?
        };
        if &actual.format != driver.format() {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        let baseline = match previous {
            Some(sealed) => Some(sealed.stats().clone()),
            None => self.store.baseline(self.history, task)?,
        };
        let stats = sample_capture(binding, &actual, self.sample_tick()?, baseline.as_ref())?;
        let plan = plan_checkpoint(task, choice, actual, stats, previous)?;
        let Some(plan) = plan else {
            if self.task(task.execution().task)? != *task {
                return Err(StoreFailure::StalePlan.into());
            }
            return previous.cloned().ok_or(StoreFailure::InvalidPlan.into());
        };
        let Write::Checkpoint(saved) = plan.write() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        let saved = saved.as_ref().clone();
        self.store.save_checkpoint(self.history, plan)?;
        Ok(saved)
    }
}
