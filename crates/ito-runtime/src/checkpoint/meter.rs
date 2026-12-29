//! Derive interval evidence from the physical flush used for this sample.
//! A desired pause by itself cannot close the writer's last interval.

use super::{
    Binding, Checkpoint, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver,
    DriverSession, MeterBaseline, Selection, Task, WorkerError, sample_task_capture,
};
use ito_domain::SharingStats;
use ito_ports::checkpoint::Capture;

pub(super) enum Flush {
    Running,
    Drained,
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    pub(super) fn flushed(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        choice: &Selection,
        previous: Option<&Checkpoint>,
        flush: Flush,
    ) -> Result<(Capture, MeterBaseline), WorkerError> {
        let actual = match flush {
            Flush::Running => driver.capture_running(self.history, binding, choice)?,
            Flush::Drained => driver.capture(self.history, binding, choice, true)?,
        };
        let stats = self.account(driver, task, binding, &actual, previous)?;
        let observed = match flush {
            Flush::Running => MeterBaseline::Open(stats),
            Flush::Drained => MeterBaseline::Drained(stats),
        };
        Ok((actual, observed))
    }

    pub(super) fn account(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        actual: &Capture,
        previous: Option<&Checkpoint>,
    ) -> Result<SharingStats, WorkerError> {
        if &actual.format != driver.format() {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        self.totals(task, binding, actual, previous)
    }

    // Both an observation and a committed seal need the same binding
    // lineage. A caller holding its prior seal can avoid loading it again.
    pub(super) fn totals(
        &self,
        task: &Task,
        binding: Binding,
        actual: &Capture,
        previous: Option<&Checkpoint>,
    ) -> Result<SharingStats, WorkerError> {
        let baseline = match previous {
            Some(sealed) => Some(sealed.baseline().clone()),
            None => self.store.baseline(self.history, task)?,
        };
        Ok(sample_task_capture(
            task,
            binding,
            actual,
            self.sample_tick()?,
            baseline.as_ref(),
        )?)
    }
}
