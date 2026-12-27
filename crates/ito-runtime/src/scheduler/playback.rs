//! One profile owns one playback memory ledger. Read leases still hold
//! ordinary permits so shutdown waits for their physical guards to close.

use super::Scheduler;
use ito_domain::TaskId;
use ito_ports::store::StoreFailure;
use std::{collections::BTreeSet, sync::PoisonError};

/// Total delivery buffers across all tasks in this profile.
pub const PLAYBACK_BYTES: usize = 64 << 20;

#[derive(Default)]
pub(super) struct Media {
    tasks: BTreeSet<u64>,
    bytes: usize,
}

/// One demand owner per task. Last-reader close releases the registration.
pub(crate) struct Registration {
    scheduler: Scheduler,
    task: TaskId,
}

impl Scheduler {
    pub(crate) fn register_playback(&self, task: TaskId) -> Result<Registration, StoreFailure> {
        let mut ledger = self.0.media.lock().map_err(|_| StoreFailure::Closed)?;
        if !ledger.tasks.insert(task.get()) {
            return Err(StoreFailure::Busy);
        }
        Ok(Registration {
            scheduler: self.clone(),
            task,
        })
    }

    /// Delivery bytes still held by active windows, including ready replies.
    pub fn playback_bytes(&self) -> Result<usize, StoreFailure> {
        Ok(self.0.media.lock().map_err(|_| StoreFailure::Closed)?.bytes)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut ledger = self
            .scheduler
            .0
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ledger.tasks.remove(&self.task.get());
    }
}

/// A reader owns exactly one replaceable allocation. Seeking at full
/// capacity can reuse the old reservation without a transient double charge.
pub(crate) struct Reservation {
    scheduler: Scheduler,
    bytes: usize,
}

impl Reservation {
    pub(crate) fn check_open(&self) -> Result<(), StoreFailure> {
        self.scheduler.check_open()
    }

    pub(crate) fn new(scheduler: &Scheduler) -> Self {
        Self {
            scheduler: scheduler.clone(),
            bytes: 0,
        }
    }

    pub(crate) fn replace<T>(
        &mut self,
        size: usize,
        previous: &mut Option<T>,
    ) -> Result<(), StoreFailure> {
        if size > self.bytes {
            self.resize(size)?;
        }
        *previous = None;
        if size < self.bytes {
            self.resize(size)?;
        }
        Ok(())
    }

    pub(crate) fn resize(&mut self, size: usize) -> Result<(), StoreFailure> {
        let mut ledger = self
            .scheduler
            .0
            .media
            .lock()
            .map_err(|_| StoreFailure::Closed)?;
        let next = (ledger.bytes - self.bytes)
            .checked_add(size)
            .filter(|&total| total <= PLAYBACK_BYTES)
            .ok_or(StoreFailure::QuotaExceeded)?;
        ledger.bytes = next;
        self.bytes = size;
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut ledger = self
            .scheduler
            .0
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ledger.bytes -= self.bytes;
    }
}
