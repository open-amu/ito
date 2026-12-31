//! Read completion, policy and counters from one matching picker sample.
//! Drop the result on revision changes, including pause and removal.

use super::{
    Binding, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, PickerSample,
    Selection, StoreFailure, Task, WorkerError,
};
use crate::routing::resolve;
use ito_domain::{Completion, SharingGoal};
use ito_engine::{
    PlanError,
    checkpoint::{completion, progress},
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
        self.observe(binding, |task, choice, actual| {
            Ok(completion(task, binding, choice, actual)?)
        })
    }

    // None requests a fresh fenced capture. Defer accounting and
    // measurement to that seal so the baseline is loaded only once.
    pub(super) fn observe_picker(
        &self,
        binding: Binding,
    ) -> Result<Option<PickerSample>, WorkerError> {
        self.observe(binding, |task, choice, actual| {
            let progress = progress(task, binding, choice, actual)?;
            // Byte deltas alone must not bypass the periodic seal interval.
            let current = progress.completion();
            if current.wanted_complete() && Some(current) != task.completion() {
                return Ok(None);
            }
            let stats = self.totals(task, binding, actual, None)?;
            Ok(Some(PickerSample::new(
                progress,
                choice
                    .file_progress(Some(&actual.verified))
                    .map_err(PlanError::from)?,
                task.checkpoint_serial(),
                actual.needs_recheck,
                &stats,
            )))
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
            let stats = self.totals(task, binding, actual, None)?;
            Ok(assess(task, binding, choice, actual, stats, goal)?)
        })
    }
}
