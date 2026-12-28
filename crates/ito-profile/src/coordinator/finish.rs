//! Close can interrupt startup before every inherited writer gets a slot.
//! The store must still confirm an empty writer set before sealing.

use super::{Arc, Slots, admission};
use crate::{Driver, ProfileError, Shared, ShutdownState, TaskId, reading::reread};
use ito_domain::{Creation, Session};
use ito_ports::{recovery::RecoverySurvey, session::DriverResolver, store::StoreFailure};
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
    if !matches!(
        error,
        ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)
    ) {
        return Err(error);
    }
    let task = reread(shared, || shared.task(task_id))?;
    if task.is_released() {
        return Ok(());
    }
    match task.creation() {
        Creation::Ready | Creation::Rejected(..) | Creation::Superseded => Ok(()),
        Creation::Bound(..) | Creation::Uncertain(_)
            if shared
                .lock
                .after_execution_exit(shared.store.history(), task.execution())
                .is_some() =>
        {
            Ok(())
        }
        Creation::Bound(..)
        | Creation::Uncertain(_)
        | Creation::Dispatching(_)
        | Creation::Quarantined { .. } => Err(error),
    }
}

pub(super) fn certify(shared: &Arc<Shared>, slots: &mut Slots) -> Result<(), ProfileError> {
    let root = shared.root()?;
    let mut shutdown = ManagedShutdown::new(
        &*shared.store,
        shared.store.history(),
        &shared.scheduler,
        &Empty,
        &shared.clock,
        &*root,
        &[],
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
                admission::settle_exits(slots, shared)?;
            }
            Ok(ShutdownState::TimedOut | ShutdownState::Pending)
            | Err(WorkerError::Storage(StoreFailure::Busy | StoreFailure::OutcomeUnknown)) => {
                std::thread::park_timeout(delay);
                delay = delay.saturating_mul(2).min(Duration::from_secs(1));
            }
            Err(error) => return Err(error.into()),
        }
    }
    shared.root.lock().map_err(|_| ProfileError::Thread)?.take();
    shared.lock.close()?;
    Ok(())
}
