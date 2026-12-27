//! Close can interrupt startup before every inherited writer gets a slot.
//! The store must still confirm an empty writer set before sealing.

use super::{Arc, Slots, admission};
use crate::{Driver, ProfileError, Shared, ShutdownState};
use ito_domain::Session;
use ito_ports::{session::DriverResolver, store::StoreFailure};
use ito_runtime::shutdown::ManagedShutdown;
use std::{sync::atomic::Ordering, time::Duration};

struct Empty;

impl DriverResolver for Empty {
    type Driver = Driver;
    fn resolve(&self, _: Session) -> Option<&Driver> {
        None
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
            Err(ito_runtime::WorkerError::Storage(
                StoreFailure::UnmatchedBinding | StoreFailure::RecoveryRequired,
            )) if !checked_exits => {
                // A failed preflight leaves admission open for retirement.
                // Never retry a missing proof indefinitely.
                checked_exits = true;
                admission::settle_exits(slots, shared)?;
            }
            Ok(ShutdownState::TimedOut | ShutdownState::Pending)
            | Err(ito_runtime::WorkerError::Storage(
                StoreFailure::Busy | StoreFailure::OutcomeUnknown,
            )) => {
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
