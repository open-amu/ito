//! Explicit pause and shutdown flushes never compete for a periodic slot.
//! Only the original driver can fence a running picker without pausing it.

use super::{
    Checkpoint, CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, DriverSession,
    Permit, PickerSample, StoreFailure, Task, WorkerError,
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
    /// Retry Busy after a competing sharing or control turn ends.
    pub fn capture(&self, binding: Binding) -> Result<Checkpoint, WorkerError> {
        self.flush(binding, Fence::UserPause, Ok)
    }

    /// Observe the current picker. Seal a newly complete selection without
    /// waiting for the periodic timer. The flush rechecks the binding and
    /// publishes only the new fenced observation. On contention retry after
    /// rereading intent. A lost commit is resolved by the next observation.
    pub fn record_completion(&self, binding: Binding) -> Result<PickerSample, WorkerError> {
        if let Some(sample) = self.observe_picker(binding)? {
            return Ok(sample);
        }
        // Discard the first observation entirely. The flush can see
        // different pieces or counters, including a failed read.
        self.flush(binding, Fence::Running, PickerSample::sealed)
    }

    /// Coalesce timer ticks and progress signals for this binding across
    /// the profile. Sample immediately, then at most once per 30 seconds.
    /// A competing control or sharing turn defers the sample for one
    /// second. On failure back off at least one second and inspect again.
    pub fn periodic(&self, binding: Binding) -> Result<Periodic, WorkerError> {
        self.scheduler
            .periodic(binding, self.clock, Periodic::Deferred, || {
                let mut permit = self.scheduler.ordinary(size_of::<Task>())?;
                let mut turn = match permit.binding_turn(binding) {
                    Ok(turn) => turn,
                    Err(StoreFailure::Busy) => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                let saved = self.refresh(turn.permit(), binding, Fence::Running)?;
                Ok(Some(Periodic::Captured(saved)))
            })
    }

    /// A host halt needs its own physical pause fence, never a fabricated
    /// user command or a periodic sample from before shutdown.
    pub(crate) fn final_capture(&self, binding: Binding) -> Result<Checkpoint, WorkerError> {
        self.flush(binding, Fence::Shutdown, Ok)
    }

    // Audit and flush the paused group without publishing any candidate
    // or counter from an interrupted or unconfirmed scan.
    pub(super) fn flush_for_retirement(
        &self,
        permit: &mut Permit,
        task: &Task,
        binding: Binding,
    ) -> Result<(), WorkerError>
    where
        S: ito_ports::checkpoint::RetirementStore,
    {
        let choice = if matches!(
            task.selection(),
            Some(ito_domain::SelectionStatus::Pending(_))
        ) {
            // An unsent replacement has no picker. The preceding selection,
            // if any, is still installed and must be flushed independently.
            let Some(prior) = task.confirmed_selection() else {
                return Ok(());
            };
            let group = self.load_workspace(permit, task, || {
                self.store.retirement_group(self.history, task, binding)
            })?;
            if group.choice.key() != prior {
                return Err(StoreFailure::StalePlan.into());
            }
            group.choice
        } else {
            // Shutdown fenced this picker independently. An unsent pause
            // authorizes no observation, so discard the flushed sample.
            self.load_selection(
                permit,
                task,
                binding,
                !task.awaiting_pause_at_retirement(binding),
            )?
        };
        let session = task.execution().session;
        let _turn = permit.driver_turn(session.instance)?;
        resolve(self.drivers, session)?.capture(self.history, binding, &choice, true)?;
        Ok(())
    }

    // Single-writer retirement already holds this binding through closure.
    pub(super) fn final_capture_in(
        &self,
        permit: &mut Permit,
        binding: Binding,
    ) -> Result<Checkpoint, WorkerError> {
        self.refresh(permit, binding, Fence::Shutdown)
    }

    // Keep the picker memory reservation through the final measurement.
    fn flush<T>(
        &self,
        binding: Binding,
        fence: Fence,
        report: impl FnOnce(Checkpoint) -> Result<T, WorkerError>,
    ) -> Result<T, WorkerError> {
        let mut permit = self.scheduler.ordinary(size_of::<Task>())?;
        let mut turn = permit.binding_turn(binding)?;
        report(self.refresh(turn.permit(), binding, fence)?)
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

    fn refresh(
        &self,
        permit: &mut Permit,
        binding: Binding,
        fence: Fence,
    ) -> Result<Checkpoint, WorkerError> {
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
        let choice = self.load_selection(permit, &task, binding, fence == Fence::UserPause)?;
        let _turn = permit.driver_turn(task.execution().session.instance)?;
        let driver = resolve(self.drivers, task.execution().session)?;
        let previous = self.compatible(driver, &task)?;
        self.seal(
            driver,
            &task,
            binding,
            choice,
            previous.as_ref(),
            match fence {
                Fence::Running => super::Flush::Running,
                Fence::UserPause | Fence::Shutdown => super::Flush::Drained,
            },
        )
    }
}
