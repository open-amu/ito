//! A single owner registers, drives and finally joins one backend. The
//! registration remains reserved on an unproven exit or panic.

mod actions;
mod hold;
mod network;
pub(crate) use hold::{Hold, Local};
pub(crate) use network::{RouteFact, trackers};
mod observation;
mod pressure;
use observation::Flow;
pub(crate) use observation::Observation;
mod registration;
mod reserved;
mod retirement;
mod transfer;
mod turn;
mod work;

pub(crate) use registration::SessionExit;
use transfer::Transfer;

use crate::reading::reread;
use crate::{
    Driver, ProfileError, Shared, Task, TaskId,
    coordinator::{Report, Signal},
};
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
    // One sample shared with the latest report until a new observation or seal.
    flow: Option<Arc<Flow>>,
    sharing: Option<ito_ports::sharing::SharingReply>,
    hold: Hold,
    network: network::Route,
    received: u64,
    checked: bool,
    inspection: Option<ito_ports::control::Action>,
}

impl<'a> SessionWorker<'a> {
    fn drive(mut self) -> Result<(), ProfileError> {
        let shared = self.shared;
        let mut schedule = DriveSchedule::default();
        let mut previous = None;
        let mut previous_intent = None;
        let mut last_probe = None;
        let mut pressure = pressure::Eligibility::default();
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
            let (task, binding, pending) = reread(shared, || {
                let (task, binding, pending) = self.snapshot(previous.take())?;
                if previous_intent != Some(task.control_version()) {
                    shared.parking.carry_settings(&shared.store, &task)?;
                    if let Some(previous) = previous_intent {
                        pressure.changed(shared, &task, previous)?;
                    }
                }
                #[cfg(test)]
                self.inject_output_full(task.control_version(), binding)?;
                self.review_hold(&task, pending)?;
                Ok((task, binding, pending))
            })?;
            previous = binding;
            // This writer may survive pause and resume. Its last sharing
            // reply and rate baseline belong to the preceding intent.
            let control_version = task.control_version();
            if previous_intent.replace(control_version) != Some(control_version) {
                self.sharing = None;
                last_probe = None;
            }
            self.retain_sample(&task);
            let closing = shared.closing.load(Ordering::Acquire);
            // A superseded create has no writer to stop. Let the
            // coordinator retry a busy drain while it is still scanning.
            if task.is_released()
                || (!closing && task.creation() == Creation::Superseded)
                || (task.creation() == Creation::Ready
                    && (closing
                        || (task.desired() == Desired::Paused && !task.recheck_requested())
                        || (task.selection().is_none()
                            && reread(shared, || shared.delivery_snapshot(self.task_id))?
                                .displaced
                                .is_none())))
            {
                return Ok(());
            }
            shared
                .demand
                .serving(&task, self.hold, pending || self.inspection.is_some());
            let work = self.work(&task, binding, pending)?;
            // A failed worker cannot switch files. A new choice can leave
            // damaged payloads behind. Carry it unsent through retirement
            // instead of requiring those old pins to pass another audit.
            let changing = self.transfer == Transfer::WaitingForFiles
                && task.confirmed_selection().is_some()
                && matches!(task.selection(), Some(SelectionStatus::Pending(_)))
                && self.root.identity().is_ok();
            let retiring = closing
                || task.recheck()==ito_domain::Recheck::Retiring
                // A selected file can disappear between the exclusive
                // inspection and the next pin or hash. Only a successor
                // may reconsider the displaced choice or replace it.
                || (task.recheck()==ito_domain::Recheck::Scanning
                    && self.hold.files() && !self.hold.full() && !self.waiting_for_root())
                || changing
                || self.files_returned(&task, &mut last_probe)?
                || (task.desired() == Desired::Paused
                    && task.completion().is_some_and(Completion::wanted_complete)
                    && shared.demand.reader_pending(&task, shared.demand.now())
                    && self.idle(&task))
                || self.retire_paused_scan(&task, binding)
                || self.transfer.retire(task.desired(), self.hold.full());
            // A successful audit is for this handoff only. If another
            // edit wins, wait for a fresh observation of the same pins.
            if self.transfer == Transfer::Interrupted {
                self.transfer = Transfer::WaitingForFiles;
            }
            let fresh = pressure.publish(&self, &task, &work, pending);
            #[cfg(all(test, unix))]
            if !retiring && self.signal.current(&task) && self.idle(&task) {
                let gate = shared.before_yield.lock().expect("yield gate").take();
                if let Some(gate) = gate {
                    gate.send(()).expect("idle");
                    crate::fixture::eventually(|| self.signal.requested());
                }
            }
            if binding.is_some()
                && (retiring
                    || (!work.contains(&DriveAction::Control) && self.yield_slot(&task, fresh)))
                && self.can_retire(&task, &work, pending)
                && let Ok(_guard) = shared.exclusive(self.task_id)
            {
                // A reader could have entered before the edit reservation.
                if (!retiring && !self.yield_slot(&task, fresh))
                    || reread(shared, || shared.task(self.task_id))? != task
                    || (!retiring && !self.claim(pressure.advanced())?)
                {
                    continue;
                }
                return self.retire(&task);
            }
            shared.parking.set(&task, self.report(&task, pending));
            match plan_drive(
                &schedule,
                control_version,
                shared.clock.elapsed(),
                self.transfer == Transfer::Active,
                &work,
            ) {
                DriveStep::Run(action) => {
                    let outcome = self.turn(action, &task, binding, pending)?;
                    if action == DriveAction::Sharing && matches!(outcome, DriveOutcome::After(_)) {
                        pressure.sampled();
                    }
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
