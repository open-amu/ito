//! A single owner registers, drives and finally joins one backend. The
//! registration remains reserved on an unproven exit or panic.

mod actions;
mod network;
mod registration;
mod reserved;
mod retirement;
mod turn;
mod work;

pub(crate) use registration::SessionExit;

use crate::reading::reread;
use crate::{Driver, ProfileError, Shared, Task, TaskBlocker, TaskId, coordinator::Signal};
use ito_domain::{Binding, Completion, Creation, Desired, SelectionStatus, Session, SourcePrivacy};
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

#[derive(Clone, Copy, Eq, PartialEq)]
enum Transfer {
    Idle,
    Active,
    WaitingForFiles,
    Interrupted,
}

impl Transfer {
    fn observed(sample: &ito_libtorrent::Observation) -> Self {
        if sample.transferring || !sample.idle || !sample.checked {
            Self::Active
        } else {
            Self::Idle
        }
    }
}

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
    transfer: Transfer,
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
            // A superseded create has no writer to stop. Let the
            // coordinator retry a busy drain while it is still scanning.
            if task.is_released()
                || (!closing && task.creation() == Creation::Superseded)
                || (task.creation() == Creation::Ready
                    && (closing || task.desired() == Desired::Paused || task.selection().is_none()))
            {
                return Ok(());
            }
            let work = self.work(&task, binding, pending)?;
            // A failed worker cannot switch files. A new choice can leave
            // damaged payloads behind. Carry it unsent through retirement
            // instead of requiring those old pins to pass another audit.
            let changing = self.transfer == Transfer::WaitingForFiles
                && task.confirmed_selection().is_some()
                && matches!(task.selection(), Some(SelectionStatus::Pending(_)))
                && self.root.identity().is_ok();
            // A successful audit is for this handoff only. If another
            // edit wins, wait for a fresh observation of the same pins.
            let retiring = closing || changing || self.transfer == Transfer::Interrupted;
            if self.transfer == Transfer::Interrupted {
                self.transfer = Transfer::WaitingForFiles;
            }
            if binding.is_some()
                && (retiring || (!work.contains(&DriveAction::Control) && self.yield_slot(&task)))
                && self.can_retire(&task, &work, pending)
                && let Ok(_guard) = shared.exclusive(self.task_id)
            {
                // A reader could have entered before the edit reservation.
                if (!retiring && !self.yield_slot(&task))
                    || reread(shared, || shared.task(self.task_id))? != task
                    || (!retiring && !self.signal.begin_yield())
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
                self.transfer == Transfer::Active,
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
                        if let Some(waiter) = self
                            .waiter
                            .as_mut()
                            .filter(|_| self.transfer == Transfer::Active)
                        {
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
}
