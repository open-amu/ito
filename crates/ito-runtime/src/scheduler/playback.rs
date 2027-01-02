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
    tables: usize,
    layouts: usize,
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
    table: usize,
    layout: usize,
}

impl Reservation {
    pub(crate) fn check_open(&self) -> Result<(), StoreFailure> {
        self.scheduler.check_open()
    }

    pub(crate) fn new(scheduler: &Scheduler) -> Self {
        Self {
            scheduler: scheduler.clone(),
            bytes: 0,
            table: 0,
            layout: 0,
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

    // A parsed index may dwarf its bencoded input. Keep at least one full
    // oversize index without displacing regular readers. Return the regular
    // charge for the caller to include with its delivery reservation.
    pub(crate) fn layout(&mut self, slots: usize) -> Result<usize, StoreFailure> {
        use crate::files::{ENVELOPE_TOKENS, LAYOUT_SLOT_BYTES};
        let budget = ENVELOPE_TOKENS * LAYOUT_SLOT_BYTES;
        let bytes = slots
            .checked_mul(LAYOUT_SLOT_BYTES)
            .filter(|&n| n <= budget)
            .ok_or(StoreFailure::OutOfRange)?;
        let (regular, bytes) = if bytes <= ito_engine::playback::CACHE_BYTES as usize {
            (bytes, 0)
        } else {
            (0, bytes)
        };
        let mut ledger = self
            .scheduler
            .0
            .media
            .lock()
            .map_err(|_| StoreFailure::Closed)?;
        ledger.layouts = (ledger.layouts - self.layout)
            .checked_add(bytes)
            .filter(|&n| n <= budget)
            .ok_or(StoreFailure::Busy)?;
        self.layout = bytes;
        Ok(regular)
    }

    /// Keep unusually large authenticated hash tables separate from
    /// delivery buffers. All owners share room for one full envelope.
    /// Dropping the pinned group returns both charges, even on cancellation.
    pub(crate) fn table(&mut self, size: usize) -> Result<(), StoreFailure> {
        use ito_ports::sources::MAX_METAINFO_BYTES;
        if size > MAX_METAINFO_BYTES {
            return Err(StoreFailure::OutOfRange);
        }
        let mut ledger = self
            .scheduler
            .0
            .media
            .lock()
            .map_err(|_| StoreFailure::Closed)?;
        ledger.tables = (ledger.tables - self.table)
            .checked_add(size)
            .filter(|&total| total <= MAX_METAINFO_BYTES)
            .ok_or(StoreFailure::Busy)?;
        self.table = size;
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
        ledger.tables -= self.table;
        ledger.layouts -= self.layout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ito_ports::sources::MAX_METAINFO_BYTES;

    #[test]
    fn a_full_digest_table_cannot_take_delivery_capacity_and_returns_its_charge_on_drop() {
        let scheduler = Scheduler::default();
        let mut first = Reservation::new(&scheduler);
        let mut next = Reservation::new(&scheduler);
        first.table(MAX_METAINFO_BYTES).expect("full table");
        assert_eq!(next.table(1), Err(StoreFailure::Busy));
        assert_eq!(scheduler.playback_bytes(), Ok(0));
        next.resize(PLAYBACK_BYTES).expect("all delivery space");
        assert_eq!(first.resize(1), Err(StoreFailure::QuotaExceeded));
        drop(first);
        next.table(MAX_METAINFO_BYTES).expect("released on close");
        assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
        assert_eq!(
            next.table(MAX_METAINFO_BYTES + 1),
            Err(StoreFailure::OutOfRange)
        );
        drop(next);
        assert_eq!(scheduler.playback_bytes(), Ok(0));
    }
}
