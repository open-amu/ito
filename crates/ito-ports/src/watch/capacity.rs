//! The open profile owns these counters. Constructing another runtime
//! endpoint must never multiply the memory budget.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::store::StoreFailure;

/// Independent of command capacity. Four concurrent materializations and
/// sixteen 1 MiB streams may coexist. All sessions share this one budget.
pub struct Capacity {
    snapshots: Arc<AtomicUsize>,
    subscriptions: Arc<AtomicUsize>,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            snapshots: Arc::new(AtomicUsize::new(super::SNAPSHOTS)),
            subscriptions: Arc::new(AtomicUsize::new(16)),
        }
    }
}

impl Capacity {
    /// Reserve a bounded snapshot before reading. Retry after another
    /// handle finishes or closes if all slots are occupied.
    pub fn snapshot(&self) -> Result<Slot, StoreFailure> {
        Slot::reserve(&self.snapshots)
    }

    /// Reserve a full stream budget before registering a subscriber.
    /// Retry after another stream disconnects if all slots are occupied.
    pub fn subscription(&self) -> Result<Slot, StoreFailure> {
        Slot::reserve(&self.subscriptions)
    }
}

/// An exclusive reservation owned by one handle until it closes or drops.
/// Returning a reservation cannot require a storage operation.
///
/// ```
/// use ito_ports::watch::Slot;
/// fn release(slot: Slot) { drop(slot) }
/// ```
///
/// ```compile_fail
/// use ito_ports::watch::Slot;
/// fn release(slot: Slot) { drop(slot); drop(slot); }
/// ```
pub struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn reserve(available: &Arc<AtomicUsize>) -> Result<Self, StoreFailure> {
        available
            .try_update(Ordering::AcqRel, Ordering::Acquire, |slots| {
                slots.checked_sub(1)
            })
            .map_err(|_| StoreFailure::Busy)?;
        Ok(Self(Arc::clone(available)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // A slot is never cloned. Its return cannot exceed the initial capacity.
        self.0.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_owns_its_credit_independently_of_the_reservation_call() {
        let capacity = Capacity::default();
        let slots = (0..16)
            .map(|_| capacity.subscription().expect("available"))
            .collect::<alloc::vec::Vec<_>>();
        assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
        drop(capacity);
        drop(slots);
    }
}
