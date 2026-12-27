//! The coordinator owns eight session slots. Only the matching session
//! thread ever calls its backend, including during drain and recovery.

mod admission;
mod finish;
mod slots;
#[cfg(test)]
mod tests;
pub(crate) use slots::Signal;

use crate::{ProfileError, Shared, Task, TaskBlocker, TaskId, session::SessionWorker};
use ito_ports::{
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

/// A profile owns one coordinator. Stop wakes its store wait. Join all
/// eight or fewer session threads before releasing the store and lock.
#[derive(Default)]
pub(crate) struct Coordinator {
    slots: Slots,
    pruned: Option<Instant>,
}

impl Coordinator {
    pub(crate) fn run(shared: &Arc<Shared>) -> Result<(), ProfileError> {
        let mut owner = Self::default();
        let result = owner.drive(shared);
        if let Err(error) = &result {
            shared.fail(error.clone());
        }
        let joined = owner.slots.join(shared);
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
            self.slots.reap(shared)?;
            if shared.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            shared.verify_lock()?;
            let mut after = None;
            let mut waiting = 0usize;
            loop {
                let ids = store.recovery_page(history, after, PAGE)?;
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
                    let task = shared.task(task_id)?;
                    match admission::assign(&mut self.slots, shared, &task) {
                        Ok(Some(reason)) => {
                            waiting = waiting
                                .saturating_add(usize::from(reason == TaskBlocker::Capacity));
                            shared.reports.set(&task, Some(reason), None);
                        }
                        Ok(None) => {}
                        Err(ProfileError::Storage(
                            StoreFailure::Busy | StoreFailure::StalePlan,
                        )) => self.slots.defer(shared, &task, TaskBlocker::Retry),
                        Err(error) => return Err(error),
                    }
                }
            }
            self.slots.request_capacity(waiting, |task_id| {
                shared.reports.can_yield(task_id, Instant::now()) && shared.playback.idle(task_id)
            });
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
            store.wait(registered, Duration::from_secs(1))?;
        }
    }
}
