//! A single owner registers, drives and finally joins one backend. The
//! registration remains reserved on an unproven exit or panic.

mod actions;
mod network;
mod registration;
mod reserved;
mod turn;

use crate::reading::reread;
use crate::{Driver, ProfileError, Shared, Task, TaskBlocker, TaskId, coordinator::Signal};
use ito_domain::{Binding, Completion, Creation, Desired, Session, SourcePrivacy};
use ito_engine::drive::{DriveAction, DriveOutcome, DriveSchedule, DriveStep, plan_drive};
use ito_fs::Root;
use ito_libtorrent::{DriverError, TransferWaiter};
use ito_ports::{
    clock::MonotonicClock, control::ControlStore, files::FileRoot, session::DriverSession,
    store::StoreFailure, watch::WatchStore,
};
use ito_runtime::{Checkpoints, Retirements, WorkerError};
use ito_sqlite::SqliteStore;
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

/// The coordinator reserves one of eight slots until this worker returns.
/// It alone owns the waiter's single hint and its checkpoint cursor. A
/// stop drains readers and active announcements before joining the driver.
pub(crate) struct SessionWorker<'a> {
    shared: &'a Arc<Shared>,
    signal: &'a Signal,
    driver: &'a Arc<Driver>,
    root: &'a Root,
    task_id: TaskId,
    privacy: SourcePrivacy,
    checkpoints: Checkpoints<'a, SqliteStore, Driver>,
    waiter: Option<TransferWaiter>,
    transferring: bool,
    completion: Option<Completion>,
    blocker: Option<TaskBlocker>,
    network: network::Route,
    checked: bool,
    inspection: Option<ito_ports::control::Action>,
    full: Option<ito_domain::ControlVersion>,
}

impl<'a> SessionWorker<'a> {
    fn drive(mut self) -> Result<(), ProfileError> {
        let shared = self.shared;
        let mut schedule = DriveSchedule::default();
        let mut previous = None;
        loop {
            *self
                .signal
                .heartbeat
                .lock()
                .map_err(|_| ProfileError::Thread)? = Instant::now();
            if shared.abandoned.load(Ordering::Acquire) {
                return Ok(());
            }
            let registered = shared.store.register()?;
            let (task, binding, pending) = reread(shared, || self.snapshot(previous.take()))?;
            previous = binding;
            if self
                .full
                .is_some_and(|control_version| control_version != task.control_version())
            {
                self.full = None;
                self.network.invalidate();
            }
            let closing = shared.closing.load(Ordering::Acquire);
            let control_version = task.control_version();
            if task.is_released()
                || (task.creation() == Creation::Ready
                    && (closing || task.desired() == Desired::Paused || task.selection().is_none()))
            {
                return Ok(());
            }
            let work = self.work(&task, binding, pending)?;
            if binding.is_some()
                && (closing || (!work.contains(&DriveAction::Control) && self.yield_slot(&task)))
                && self.can_retire(&task, &work, pending)
                && let Ok(_guard) = shared.exclusive(self.task_id)
            {
                // A reader could have entered before the edit reservation.
                if (!closing && !self.yield_slot(&task))
                    || reread(shared, || shared.task(self.task_id))? != task
                    || (!closing && !self.signal.begin_yield())
                {
                    continue;
                }
                return self.retire(&task);
            }
            shared
                .reports
                .set(&task, self.reason(&task), self.completion);
            match plan_drive(
                &schedule,
                control_version,
                shared.clock.elapsed(),
                self.transferring,
                &work,
            ) {
                DriveStep::Run(action) => {
                    let outcome = self.turn(action, &task, binding, pending)?;
                    // Let the coordinator retry a blocked drain without
                    // occupying a session. During close we still own it.
                    if action == DriveAction::Recover
                        && outcome == DriveOutcome::Retry
                        && task.desired() == Desired::Removed
                        && matches!(task.creation(), Creation::Bound(..))
                        && !shared.closing.load(Ordering::Acquire)
                    {
                        return Ok(());
                    }
                    let now = shared.clock.elapsed();
                    if action == DriveAction::Restrict && outcome == DriveOutcome::Done {
                        schedule.record(
                            control_version,
                            DriveAction::Network,
                            DriveOutcome::After(Duration::from_millis(250)),
                            now,
                        );
                    }
                    schedule.record(control_version, action, outcome, now);
                }
                DriveStep::Wait(delay) => {
                    if !delay.is_zero() {
                        if let Some(waiter) = self.waiter.as_mut().filter(|_| self.transferring) {
                            waiter.wait(delay)?;
                        } else {
                            shared.store.wait(registered, delay)?;
                        }
                    }
                    schedule.wake();
                }
            }
        }
    }

    fn yield_slot(&self, task: &Task) -> bool {
        let reports = &self.shared.reports;
        self.signal.requested()
            && self.shared.playback.idle(self.task_id)
            && reports.can_yield_current(task, self.blocker, self.completion, Instant::now())
            && self.root.identity().is_ok()
    }

    fn can_retire(&self, task: &Task, work: &[DriveAction], pending: bool) -> bool {
        task.desired() != Desired::Removed
            && !task.is_frozen()
            // A requested selection can outlive this session. A send
            // grant or unresolved inspection must settle here first.
            && !pending && self.inspection.is_none()
            && (!work.contains(&DriveAction::Control)
                || (self.blocker == Some(TaskBlocker::Files) && task.confirmed_selection().is_some()))
    }

    fn retire(mut self, task: &Task) -> Result<(), ProfileError> {
        let shared = self.shared;
        registration::drain(shared, self.task_id)?;
        self.waiter = None;
        let history = shared.store.history();
        let next =
            ito_runtime::registration_session(history, task, Some(self.driver.session().epoch))?;
        // Return the interrupted scan's reservation before the final flush.
        drop(self.checkpoints);
        let mut worker = Retirements::new(
            &*shared.store,
            history,
            &**self.driver,
            &shared.scheduler,
            &shared.clock,
        );
        let mut delay = Duration::from_millis(10);
        while !shared.abandoned.load(Ordering::Acquire) {
            match worker.retire(self.task_id, next, self.root) {
                Ok(_) => return Ok(()),
                Err(WorkerError::Storage(
                    StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
                )) => {
                    let current = reread(shared, || shared.task(self.task_id))?;
                    if current.execution().session == next {
                        return Ok(());
                    }
                }
                // The root must be reachable to verify a drain. Hold the
                // same registration across the caller's close deadline.
                Err(WorkerError::Storage(StoreFailure::Unavailable))
                    if self.root.identity() == Err(StoreFailure::Unavailable) => {}
                Err(error) => return Err(error.into()),
            }
            std::thread::park_timeout(delay);
            delay = delay.saturating_mul(2).min(Duration::from_secs(1));
        }
        Ok(())
    }
}
