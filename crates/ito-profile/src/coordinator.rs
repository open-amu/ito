//! Only the matching session thread calls its backend, even during drain and recovery.

mod admission;
mod cleanup;
mod finish;
mod parking;
pub(crate) use parking::{Parked, Parking, Report};
mod queue;
use queue::{Scan, SlotPressure};

enum Admission<'a> {
    Rank(&'a mut Scan),
    Reserve(SlotPressure),
    #[cfg(test)]
    Direct,
}
mod slots;
#[cfg(test)]
mod tests;
pub(crate) use slots::Signal;

use crate::{ProfileError, Shared, Task, TaskId, reading::reread, session::SessionWorker};
use ito_ports::{
    delivery::DeliverySnapshot,
    recovery::RecoveryStore,
    store::StoreFailure,
    watch::{Retention, WatchStore},
};
use ito_runtime::Watch;
use slots::Slots;
use std::{
    num::NonZeroU16,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

const PAGE: NonZeroU16 = NonZeroU16::new(64).expect("page size");

// A failed read cannot identify a control version to defer. Revisit just
// this task on the next scan, without charging it against capacity.
fn observed<T>(read: Result<T, ProfileError>) -> Result<Option<T>, ProfileError> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// A profile owns one coordinator. Stop wakes its store wait. Join all
/// eight or fewer session threads before releasing the store and lock.
#[derive(Default)]
pub(crate) struct Coordinator {
    slots: Slots,
    pruned: Option<Instant>,
    cleanup: Option<ito_ports::deletion::DeletionId>,
}

impl Coordinator {
    pub(crate) fn run(shared: &Arc<Shared>) -> Result<(), ProfileError> {
        let mut owner = Self::default();
        let result = owner.drive(shared);
        if let Err(error) = &result {
            shared.fail(error.clone());
        }
        let joined = owner.slots.join(shared);
        shared.playback.join_direct()?;
        shared.announcers.join()?;
        joined?;
        result?;
        if shared.abandoned.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        finish::certify(shared, &mut owner.slots)
    }

    fn drive(&mut self, shared: &Arc<Shared>) -> Result<(), ProfileError> {
        let store = &*shared.store;
        let history = store.history();
        loop {
            let registered = store.register()?;
            let mut scan = self.slots.reap(shared)?;
            shared.playback.reap_direct()?;
            if shared.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            shared.verify_lock()?;
            let mut after = None;
            loop {
                let ids = reread(shared, || Ok(store.recovery_page(history, after, PAGE)?))?;
                if ids.is_empty() {
                    break;
                }
                for task_id in ids {
                    if shared.closing.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    after = Some(task_id);
                    if self.slots.active(task_id) {
                        continue;
                    }
                    self.visit(
                        shared,
                        shared.delivery_snapshot(task_id),
                        Admission::Rank(&mut scan),
                    )?;
                }
            }
            self.allocate(shared, scan)?;
            if self
                .pruned
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(60))
            {
                let retention = Retention {
                    seconds: 7 * 86_400,
                    bytes: 64 * 1024 * 1024,
                };
                match Watch::new(store).prune(history, retention) {
                    Ok(_) => self.pruned = Some(Instant::now()),
                    Err(ito_runtime::ServiceError::Storage(StoreFailure::Busy)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let wait = match shared.redistribute(Instant::now()) {
                Ok(remaining) => remaining,
                Err(ProfileError::Storage(
                    StoreFailure::Busy | StoreFailure::Full | StoreFailure::OutputFull,
                )) => Duration::from_secs(1),
                Err(ProfileError::Closed) if shared.closing.load(Ordering::Acquire) => {
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            if !self.clean_one(shared)? {
                store.wait(registered, wait)?;
            }
        }
    }

    fn allocate(&mut self, shared: &Arc<Shared>, scan: Scan) -> Result<(), ProfileError> {
        self.slots.withdraw();
        let mut waiting = scan.waiting();
        // Each ranked key is a hint. Read again before probing inherited
        // files or transferring a request to a worker.
        while !self.slots.full() {
            let Some(waiter) = waiting.next() else { break };
            if shared.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            self.visit(
                shared,
                shared.delivery_snapshot(waiter.task),
                Admission::Reserve(waiter),
            )?;
        }
        self.slots
            .request_capacity(waiting, |task_id, control_version| {
                !shared
                    .demand
                    .pending(task_id, control_version, shared.demand.now())
            });
        Ok(())
    }

    #[cfg(test)]
    fn admit(
        &mut self,
        shared: &Arc<Shared>,
        read: Result<DeliverySnapshot, ProfileError>,
    ) -> Result<Option<Parked>, ProfileError> {
        self.visit(shared, read, Admission::Direct)
    }

    fn visit(
        &mut self,
        shared: &Arc<Shared>,
        read: Result<DeliverySnapshot, ProfileError>,
        pass: Admission<'_>,
    ) -> Result<Option<Parked>, ProfileError> {
        let Some(snapshot) = observed(read)? else {
            return Ok(None);
        };
        match admission::assign(&mut self.slots, shared, &snapshot, pass) {
            Ok(reason) => {
                if let Some(wait) = &reason {
                    shared
                        .parking
                        .set(&snapshot.task, Report::Waiting(wait.clone()));
                }
                Ok(reason)
            }
            Err(ProfileError::Storage(
                StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::UnmatchedBinding,
            )) => {
                self.slots.defer(shared, &snapshot.task, Parked::Retry);
                Ok(Some(Parked::Retry))
            }
            Err(error) => Err(error),
        }
    }
}
