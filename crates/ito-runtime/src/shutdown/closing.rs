//! Closure can be retried after a lost response. Never lose a successful
//! fence or treat an independent lock failure as a reason to write again.

mod retirement;
mod stamp;
pub(super) use stamp::Stamp;

use crate::{WorkerError, routing::resolve};
use ito_domain::{Binding, Creation, Desired, SelectionStatus, Task};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointStore, UnsealedWriter},
    session::DriverResolver,
    shutdown::{ShutdownDriver, StoppedWriter},
    store::{Claim, History, StoreFailure},
};

enum Halt {
    Live,
    Paused,
    Flushed(Stamp),
    Unsealed(Stamp),
    Retired(Stamp, UnsealedWriter),
    Closed(Stamp, StoppedWriter),
}

pub(crate) struct Closing {
    binding: Binding,
    halt: Halt,
}

impl Closing {
    pub(crate) fn new(binding: Binding) -> Self {
        Self {
            binding,
            halt: Halt::Live,
        }
    }

    pub(crate) fn binding(&self) -> Binding {
        self.binding
    }

    pub(crate) fn snapshot(
        &self,
        store: &impl CheckpointStore,
        history: History,
    ) -> Result<Task, WorkerError> {
        self.inspect(store, history, false)
    }

    pub(crate) fn retirement_snapshot(
        &self,
        store: &impl CheckpointStore,
        history: History,
    ) -> Result<Task, WorkerError> {
        self.inspect(store, history, true)
    }

    fn inspect(
        &self,
        store: &impl CheckpointStore,
        history: History,
        retiring: bool,
    ) -> Result<Task, WorkerError> {
        let view = store.control_snapshot(history, self.binding)?;
        if view.recovery_required {
            return Err(WorkerError::RecoveryRequired);
        }
        let task = view.task;
        if view.retired
            || task.execution() != self.binding.attempt.execution
            || task.creation() != Creation::Bound(self.binding.attempt.number, self.binding.id)
            || task.desired() == Desired::Removed
            || task.is_frozen()
            || view.claim != Claim::held_by(&task)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        if !retiring && task.rechecking() {
            return Err(WorkerError::CheckpointRecheckRequired(self.binding));
        }
        if view.pending.is_some()
            || (!retiring && matches!(task.selection(), Some(SelectionStatus::Pending(_))))
            // An unsent intent can travel to the replacement. Its own
            // retirement fence still needs physical proof of closure.
            || (!retiring
                && matches!(self.halt, Halt::Live | Halt::Paused)
                && task.desired() == Desired::Paused
                && task.writers().binding_paused(self.binding) != Some(true))
        {
            // Only preflight can still let a host finish user controls.
            // A newly pending command after sealing invalidates this plan.
            return Err(match self.halt {
                Halt::Live => StoreFailure::Busy,
                Halt::Paused
                | Halt::Flushed(_)
                | Halt::Unsealed(_)
                | Halt::Retired(..)
                | Halt::Closed(..) => StoreFailure::StalePlan,
            }
            .into());
        }
        if let Halt::Flushed(stamp)
        | Halt::Unsealed(stamp)
        | Halt::Retired(stamp, _)
        | Halt::Closed(stamp, _) = self.halt
        {
            stamp.check(&task)?;
        }
        Ok(task)
    }

    pub(crate) fn pause<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
    ) -> Result<bool, WorkerError> {
        if matches!(self.halt, Halt::Live) {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            if !driver.pause_for_shutdown(history, self.binding)? {
                return Ok(false);
            }
            self.halt = Halt::Paused;
        }
        Ok(true)
    }

    // Only retirement transfers the claim to a fresh full scan. The
    // physical pause and flush still fence the old writer before close.
    pub(crate) fn flush_for_retirement(
        &mut self,
        task: &Task,
        flush: impl FnOnce(Binding) -> Result<(), WorkerError>,
    ) -> Result<(), WorkerError> {
        if !matches!(task.selection(), Some(SelectionStatus::Pending(_)))
            && (!task.rechecking() || task.checkpoint_serial().is_some())
        {
            return Err(StoreFailure::StalePlan.into());
        }
        if matches!(self.halt, Halt::Paused) {
            flush(self.binding)?;
            self.halt = Halt::Flushed(Stamp::from_task(task));
        }
        Ok(())
    }

    pub(crate) fn flush(
        &mut self,
        store: &impl CheckpointStore,
        history: History,
        retiring: bool,
        capture: impl FnOnce(Binding) -> Result<Checkpoint, WorkerError>,
    ) -> Result<(), WorkerError> {
        if matches!(self.halt, Halt::Paused) {
            let task = self.inspect(store, history, retiring)?;
            if task.rechecking() || matches!(task.selection(), Some(SelectionStatus::Pending(_))) {
                return Err(StoreFailure::StalePlan.into());
            }
            let stamp = if task.confirmed_selection().is_some() {
                let saved = capture(self.binding)?;
                let next = self.inspect(store, history, retiring)?;
                if next.checkpoint_serial() != Some(saved.serial())
                    || next.confirmed_selection() != Some(saved.selection().key())
                    || task.control_version() != next.control_version()
                {
                    return Err(StoreFailure::StalePlan.into());
                }
                Stamp::from_task(&next)
            } else {
                if task.checkpoint_serial().is_some() {
                    return Err(StoreFailure::StalePlan.into());
                }
                Stamp::from_task(&task)
            };
            self.halt = Halt::Flushed(stamp);
        }
        Ok(())
    }

    pub(crate) fn close<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
    ) -> Result<(Stamp, StoppedWriter), WorkerError> {
        if let Halt::Flushed(stamp) = self.halt {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            let stopped = driver.close_writer(history, self.binding)?;
            if stopped.binding != self.binding || stopped.history != history {
                return Err(StoreFailure::UnmatchedBinding.into());
            }
            self.halt = Halt::Closed(stamp, stopped);
        }
        let Halt::Closed(stamp, stopped) = self.halt else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        Ok((stamp, stopped))
    }
}
