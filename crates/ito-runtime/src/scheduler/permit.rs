//! The last owner returns message, byte and instance reservations together.

use super::{Lane, Scheduler};
use ito_domain::InstanceId;
use ito_ports::store::StoreFailure;
use std::sync::PoisonError;

/// The sole owner of these charges. A driver cannot release its own permit.
pub(crate) struct Permit {
    scheduler: Scheduler,
    lane: Lane,
    bytes: usize,
    instance: Option<InstanceId>,
}

impl Permit {
    pub(super) fn acquire(
        scheduler: &Scheduler,
        lane: Lane,
        bytes: usize,
        instance: Option<InstanceId>,
    ) -> Result<Self, StoreFailure> {
        scheduler
            .ledger()?
            .acquire(scheduler.0.limits, lane, bytes, instance)?;
        Ok(Self {
            scheduler: scheduler.clone(),
            lane,
            bytes,
            instance,
        })
    }

    // Charge the allocation, including unused capacity. A response that
    // exceeds the budget cannot enter the writer queue.
    pub(crate) fn include<T>(&mut self, values: &Vec<T>) -> Result<(), StoreFailure> {
        let extra = values
            .capacity()
            .checked_mul(size_of::<T>())
            .ok_or(StoreFailure::OutOfRange)?;
        self.charge(extra)
    }

    pub(crate) fn charge(&mut self, extra: usize) -> Result<(), StoreFailure> {
        let total = self
            .bytes
            .checked_add(extra)
            .ok_or(StoreFailure::OutOfRange)?;
        self.scheduler
            .ledger()?
            .include(self.scheduler.0.limits, self.lane, extra)?;
        self.bytes = total;
        Ok(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let shared = &self.scheduler.0;
        let mut ledger = shared.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        ledger.release(self.lane, self.bytes, self.instance);
        if ledger.sealed && ledger.used().messages == 0 {
            shared.drained.notify_all();
        }
    }
}
