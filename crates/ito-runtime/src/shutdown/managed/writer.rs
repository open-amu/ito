//! Closure can be retried after a lost response. Never lose a successful
//! fence or treat an independent lock failure as a reason to write again.

use super::{
    Binding, CheckpointStore, Checkpoints, DriverResolver, FileRoot, History, Instant,
    ShutdownDriver, ShutdownProof, StoreFailure, WorkerError, resolve,
};
use ito_domain::{CheckpointSerial, Creation, Desired, Revision, SelectionStatus, Task};
use ito_ports::{files::DrainLease, shutdown::StoppedWriter, store::Claim};

#[derive(Clone, Copy)]
struct Stamp {
    revision: Revision,
    serial: Option<CheckpointSerial>,
}

enum State<F: FileRoot> {
    Live,
    Paused,
    Flushed(Stamp),
    Closed(Stamp, StoppedWriter),
    Exclusive(Stamp, StoppedWriter, DrainLease<F>),
}

pub(super) struct Writer<'a, F: FileRoot> {
    pub(super) root: &'a F,
    pub(super) binding: Binding,
    state: State<F>,
}

impl<'a, F: FileRoot> Writer<'a, F> {
    pub(super) fn new(binding: Binding, root: &'a F) -> Self {
        Self {
            binding,
            root,
            state: State::Live,
        }
    }

    pub(super) fn snapshot(
        &self,
        store: &impl CheckpointStore,
        history: History,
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
        if task.rechecking() {
            return Err(WorkerError::CheckpointRecheckRequired(self.binding));
        }
        if view.pending.is_some()
            || matches!(task.selection(), Some(SelectionStatus::Pending(_)))
            || (task.desired() == Desired::Paused
                && task.writers().binding_paused(self.binding) != Some(true))
        {
            // Only preflight can still let a host finish user controls.
            // A newly pending command after sealing invalidates this plan.
            return Err(match self.state {
                State::Live => StoreFailure::Busy,
                State::Paused | State::Flushed(_) | State::Closed(..) | State::Exclusive(..) => {
                    StoreFailure::StalePlan
                }
            }
            .into());
        }
        Ok(task)
    }

    pub(super) fn pause<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
    ) -> Result<bool, WorkerError> {
        if matches!(self.state, State::Live) {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            if !driver.pause_for_shutdown(history, self.binding)? {
                return Ok(false);
            }
            self.state = State::Paused;
        }
        Ok(true)
    }

    pub(super) fn retire<S: CheckpointStore, R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        store: &S,
        history: History,
        drivers: &R,
        worker: &Checkpoints<'_, S, R>,
        deadline: Instant,
    ) -> Result<bool, WorkerError> {
        if matches!(self.state, State::Paused) {
            let task = self.snapshot(store, history)?;
            let stamp = if task.confirmed_selection().is_some() {
                let saved = worker.final_capture(self.binding)?;
                let next = self.snapshot(store, history)?;
                if next.checkpoint_serial() != Some(saved.serial())
                    || next.confirmed_selection() != Some(saved.selection().key())
                    || task.control_version() != next.control_version()
                {
                    return Err(StoreFailure::StalePlan.into());
                }
                Stamp {
                    revision: next.revision(),
                    serial: Some(saved.serial()),
                }
            } else {
                Stamp {
                    revision: task.revision(),
                    serial: None,
                }
            };
            self.state = State::Flushed(stamp);
        }
        if let State::Flushed(stamp) = self.state {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            let stopped = driver.close_writer(history, self.binding)?;
            if stopped.binding != self.binding || stopped.history != history {
                return Err(StoreFailure::UnmatchedBinding.into());
            }
            self.state = State::Closed(stamp, stopped);
        }
        if let State::Closed(stamp, stopped) = self.state {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let group = store.manifest(history, self.binding.attempt.execution.task)?;
            let lease = DrainLease::acquire(self.root, group)?;
            self.state = State::Exclusive(stamp, stopped, lease);
        }
        Ok(matches!(self.state, State::Exclusive(..)))
    }

    pub(super) fn proof(&self) -> Result<ShutdownProof<'_>, StoreFailure> {
        let State::Exclusive(stamp, stopped, ref lease) = self.state else {
            return Err(StoreFailure::InvalidPlan);
        };
        ShutdownProof::new(stopped, stamp.revision, stamp.serial, lease)
    }
}
