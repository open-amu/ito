//! Read completion, policy and counters from one matching picker sample.
//! Drop the result on revision changes, including pause and removal.

use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Selection,
    StoreFailure, Task, WorkerError, sample_task_capture,
};
use crate::routing::resolve;
use ito_domain::{Completion, SharingGoal};
use ito_engine::{
    checkpoint::completion,
    sharing::{SharingAssessment, assess},
};
use ito_ports::checkpoint::Capture;

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    fn observe<T>(
        &self,
        binding: Binding,
        evaluate: impl FnOnce(&Task, &Selection, &Capture) -> Result<T, WorkerError>,
    ) -> Result<T, WorkerError> {
        let owner = binding.attempt.execution;
        let task = self.task(owner.task)?;
        if task.rechecking() && task.writers().contains(binding) {
            return Err(WorkerError::CheckpointRecheckRequired(binding));
        }
        let (permit, choice) = self.selection(&task, binding, false)?;
        let _turn = permit.driver_turn(owner.session.instance)?;
        let driver = resolve(self.drivers, owner.session)?;
        let actual = driver.capture(self.history, binding, &choice, false)?;
        if &actual.format != driver.format() {
            return Err(WorkerError::IncompatibleCheckpoint(owner.session));
        }
        let result = evaluate(&task, &choice, &actual)?;
        if self.task(owner.task)? != task {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(result)
    }

    /// Read only the installed priorities and filtered picker on the current
    /// binding. A concurrent change requires another observation.
    pub fn completion(&self, binding: Binding) -> Result<Completion, WorkerError> {
        self.observe_completion(binding).map(|(current, _)| current)
    }

    pub(super) fn observe_completion(
        &self,
        binding: Binding,
    ) -> Result<(Completion, Option<Completion>), WorkerError> {
        self.observe(binding, |task, choice, actual| {
            Ok((
                completion(task, binding, choice, actual)?,
                task.completion(),
            ))
        })
    }

    /// Inspect eligibility without changing the task, its counters or the
    /// driver's upload policy. Retry Busy on a later scheduler turn.
    pub fn sharing(
        &self,
        binding: Binding,
        goal: &SharingGoal,
    ) -> Result<SharingAssessment, WorkerError> {
        self.observe(binding, |task, choice, actual| {
            let baseline = self.store.baseline(self.history, task)?;
            let stats = sample_task_capture(
                task,
                binding,
                actual,
                self.sample_tick()?,
                baseline.as_ref(),
            )?;
            Ok(assess(task, binding, choice, actual, stats, goal)?)
        })
    }
}
