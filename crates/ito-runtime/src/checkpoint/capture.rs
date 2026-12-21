//! Explicit pause and shutdown flushes never compete for a periodic slot.
//! Only the original driver can fence a running picker without pausing it.

use super::{
    Checkpoint, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, DriverSession,
    Task, WorkerError,
};
use crate::routing::resolve;
use ito_domain::{Binding, Desired, DomainError};
use ito_engine::PlanError;
use std::time::Duration;

/// One scheduling result for progress-driven checkpointing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Periodic {
    /// Flushed readback, possibly reusing an unchanged committed serial.
    Captured(Checkpoint),
    /// Schedule a single new inspection after this monotonic delay.
    Deferred(Duration),
}

#[derive(Clone, Copy, PartialEq)]
enum Fence {
    UserPause,
    Running,
    Shutdown,
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    /// Flush an observed user pause. A lost commit is safe to retry on
    /// the same binding. Finish [Self::recheck] on a replacement first.
    pub fn capture(&self, binding: Binding) -> Result<Checkpoint, WorkerError> {
        self.refresh(binding, Fence::UserPause)
    }

    /// Coalesce timer ticks and progress signals for this binding across
    /// the profile. Sample immediately, then at most once per 30 seconds.
    /// On failure back off at least one second and inspect again.
    pub fn periodic(&self, binding: Binding) -> Result<Periodic, WorkerError> {
        self.scheduler
            .periodic(binding, self.clock, Periodic::Deferred, || {
                self.refresh(binding, Fence::Running)
                    .map(Periodic::Captured)
            })
    }

    /// A host halt needs its own physical pause fence, never a fabricated
    /// user command or a periodic sample from before shutdown.
    pub(crate) fn final_capture(&self, binding: Binding) -> Result<Checkpoint, WorkerError> {
        self.refresh(binding, Fence::Shutdown)
    }

    // Only handoff may reinterpret an incompatible historical layout by
    // scanning every selected piece. A live picker cannot change dialect.
    pub(super) fn compatible(
        &self,
        driver: &R::Driver,
        task: &Task,
    ) -> Result<Option<Checkpoint>, WorkerError> {
        let previous = self.store.checkpoint(self.history, task)?;
        if previous
            .as_ref()
            .is_some_and(|saved| saved.format() != driver.format())
        {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        Ok(previous)
    }

    fn refresh(&self, binding: Binding, fence: Fence) -> Result<Checkpoint, WorkerError> {
        let task = self.task(binding.attempt.execution.task)?;
        if task.rechecking() && task.writers().contains(binding) {
            return Err(WorkerError::CheckpointRecheckRequired(binding));
        }
        let ready = match fence {
            Fence::Shutdown => true,
            Fence::UserPause => task.desired() == Desired::Paused,
            Fence::Running => {
                task.desired() == Desired::Run
                    && task.writers().binding_paused(binding) == Some(false)
            }
        };
        if !ready {
            return Err(PlanError::Domain(DomainError::NotReady).into());
        }
        let (permit, choice) = self.selection(&task, binding, fence == Fence::UserPause)?;
        let _turn = permit.driver_turn(task.execution().session.instance)?;
        let driver = resolve(self.drivers, task.execution().session)?;
        let previous = self.compatible(driver, &task)?;
        self.seal(
            driver,
            &task,
            binding,
            choice,
            previous.as_ref(),
            fence == Fence::Running,
        )
    }
}
