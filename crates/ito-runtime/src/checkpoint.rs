//! Only a flushed readback under an observed pause may become durable.
//! Completion is a separate, transient observation, never a read grant.

mod budget;
mod observe;
mod restart;

use crate::{
    WorkerError,
    delivery::snapshot,
    routing::resolve,
    scheduler::{Permit, Scheduler},
};
use budget::Workspace;
use ito_domain::{Binding, Selection, Task, TaskId};
use ito_engine::{
    PlanError,
    checkpoint::{plan_checkpoint, sample},
};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointDriver, CheckpointStore},
    session::{DriverResolver, DriverSession},
    store::{Claim, History, StoreFailure, Write},
};
use restart::Cursor;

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
        let key = task.confirmed_selection().ok_or(StoreFailure::StalePlan)?;
        task.check_capture(binding, key, flush)
            .map_err(PlanError::from)?;
        let Workspace { permit, choice, .. } = self.workspace(task)?;
        if choice.key() != key {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok((permit, choice))
    }

    /// Audit every pin and flush a paused writer. Retry Busy with backoff.
    /// On a lost commit, repeat capture on the same unchanged binding.
    /// A replacement picker must first finish [Self::recheck].
    pub fn capture(&self, binding: Binding) -> Result<Checkpoint, WorkerError> {
        let task = self.task(binding.attempt.execution.task)?;
        if task.rechecking() && task.writers().contains(binding) {
            return Err(WorkerError::CheckpointRecheckRequired(binding));
        }
        let (permit, choice) = self.selection(&task, binding, true)?;
        let _turn = permit.driver_turn(task.execution().session.instance)?;
        let driver = resolve(self.drivers, task.execution().session)?;
        let previous = self.store.checkpoint(self.history, &task)?;
        // The same live session cannot change the meaning of its picker.
        // Only a verified handoff can introduce a different format.
        if previous
            .as_ref()
            .is_some_and(|saved| saved.format() != driver.format())
        {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        self.seal(driver, &task, binding, choice, previous.as_ref())
    }

    fn seal(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        choice: Selection,
        previous: Option<&Checkpoint>,
    ) -> Result<Checkpoint, WorkerError> {
        let actual = driver.capture(self.history, binding, &choice, true)?;
        if &actual.format != driver.format() {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        let baseline = match previous {
            Some(sealed) => Some(sealed.stats().clone()),
            None => self.store.baseline(self.history, task)?,
        };
        let stats = sample(
            binding,
            actual.downloaded_bytes,
            self.sample_tick()?,
            baseline.as_ref(),
        )?;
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
