//! Close can interrupt startup before every inherited writer gets a slot.
//! The store must still confirm an empty writer set before sealing.

use super::{Arc, PAGE, Slots};
use crate::{
    Driver, ProfileError, Shared, ShutdownState, TaskId, reading::reread, shared::RegistrationPath,
};
use ito_domain::{Creation, Session};
use ito_ports::{
    control::ControlStore, recovery::RecoveryStore, session::DriverResolver, store::StoreFailure,
};
use ito_runtime::{WorkerError, shutdown::ManagedShutdown};
use std::{sync::atomic::Ordering, time::Duration};

struct Empty;

impl DriverResolver for Empty {
    type Driver = Driver;
    fn resolve(&self, _: Session) -> Option<&Driver> {
        None
    }
}

// An edit can supersede an unused reservation during close. Only preflight
// and the final transaction can establish the absence of a live writer.
pub(super) fn check_reservation(
    shared: &Shared,
    task_id: TaskId,
    error: ProfileError,
) -> Result<(), ProfileError> {
    let task = reread(shared, || shared.task(task_id))?;
    if task.is_released() {
        return Ok(());
    }
    match (task.creation(), shared.registration_path(&task)) {
        (Creation::Ready | Creation::Rejected(..) | Creation::Superseded, _)
        | (Creation::Bound(..) | Creation::Uncertain(_), RegistrationPath::SettleExit) => Ok(()),
        // A control edit can invalidate a bound restart after the worker's
        // first read. As with Skip on entry, let the final preflight reject
        // the old writer until its exit is proven.
        (Creation::Bound(..), RegistrationPath::Skip)
            if error == ProfileError::Storage(StoreFailure::StalePlan) =>
        {
            Ok(())
        }
        (
            Creation::Bound(..) | Creation::Uncertain(_),
            RegistrationPath::Skip | RegistrationPath::Driver,
        )
        | (Creation::Dispatching(_) | Creation::Quarantined { .. }, _) => Err(error),
    }
}

pub(super) fn certify(shared: &Arc<Shared>, slots: &mut Slots) -> Result<(), ProfileError> {
    let mut shutdown = ManagedShutdown::<_, _, ito_fs::Root>::with_roots(
        &*shared.store,
        shared.store.history(),
        &shared.scheduler,
        &Empty,
        &shared.clock,
        std::iter::empty(),
    )?;
    let mut delay = Duration::from_millis(10);
    let mut checked_exits = false;
    loop {
        if shared.abandoned.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        shared.verify_lock()?;
        match shutdown.close(Duration::from_secs(1)) {
            Ok(ShutdownState::Clean) => break,
            Err(
                WorkerError::RecoveryRequired
                | WorkerError::Storage(
                    StoreFailure::UnmatchedBinding | StoreFailure::RecoveryRequired,
                ),
            ) if !checked_exits => {
                // A failed preflight leaves admission open for retirement.
                // Never retry a missing proof indefinitely.
                checked_exits = true;
                settle_exits(slots, shared)?;
            }
            Ok(ShutdownState::TimedOut | ShutdownState::Pending)
            | Err(WorkerError::Storage(StoreFailure::Busy | StoreFailure::OutcomeUnknown)) => {
                std::thread::park_timeout(delay);
                delay = delay.saturating_mul(2).min(Duration::from_secs(1));
            }
            Err(error) => return Err(error.into()),
        }
    }
    shared
        .roots
        .lock()
        .map_err(|_| ProfileError::Thread)?
        .take();
    shared.lock.close()?;
    Ok(())
}

// All live sessions have joined. Only the independent exit path is allowed
// now. Starting a new writer or restarting a checkpoint would widen custody.
fn settle_exits(slots: &mut Slots, shared: &Arc<Shared>) -> Result<(), ProfileError> {
    let history = shared.store.history();
    if reread(shared, || Ok(shared.store.recovery_watermark(history)?))?.is_some() {
        return Ok(());
    }
    let mut after = None;
    loop {
        let tasks = reread(shared, || {
            Ok(shared.store.recovery_page(history, after, PAGE)?)
        })?;
        if tasks.is_empty() {
            return Ok(());
        }
        for task_id in tasks {
            if shared.abandoned.load(Ordering::Acquire) {
                return Err(ProfileError::Closed);
            }
            after = Some(task_id);
            let task = reread(shared, || shared.task(task_id))?;
            if task.is_frozen()
                || task.is_released()
                || shared.registration_path(&task) != RegistrationPath::SettleExit
            {
                continue;
            }
            if let Some(binding) = task.writers().bindings().next()
                && reread(shared, || {
                    Ok(shared.store.control_snapshot(history, binding)?)
                })?
                .retired
            {
                continue;
            }
            // Join each reservation even if the next page cannot be read.
            slots.spawn(shared, task_id)?;
            slots.join(shared)?;
        }
    }
}
