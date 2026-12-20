//! The open profile owns these counters. Constructing another runtime
//! endpoint must never multiply the memory budget.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::store::StoreFailure;

/// Independent of command capacity. Four concurrent materializations and
/// sixteen 1 MiB streams may coexist. All sessions share this one budget.
pub struct Capacity {
    snapshots: AtomicUsize,
    subscriptions: AtomicUsize,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            snapshots: AtomicUsize::new(4),
            subscriptions: AtomicUsize::new(16),
        }
    }
}

impl Capacity {
    /// Reserve a bounded snapshot before reading. Retry after another
    /// handle finishes or closes if all slots are occupied.
    pub fn snapshot(&self) -> Result<Slot<'_>, StoreFailure> {
        Slot::reserve(&self.snapshots)
    }

    /// Reserve a full stream budget before registering a subscriber.
    /// Retry after another stream disconnects if all slots are occupied.
    pub fn subscription(&self) -> Result<Slot<'_>, StoreFailure> {
        Slot::reserve(&self.subscriptions)
    }
}

/// An exclusive reservation owned by one handle until it closes or drops.
/// Returning a reservation cannot require a storage operation.
///
/// ```
/// use ito_ports::watch::Slot;
/// fn release(slot: Slot<'_>) { drop(slot) }
/// ```
///
/// ```compile_fail
/// use ito_ports::watch::Slot;
/// fn release(slot: Slot<'_>) { drop(slot); drop(slot); }
/// ```
pub struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn reserve(available: &'a AtomicUsize) -> Result<Self, StoreFailure> {
        available
            .try_update(Ordering::AcqRel, Ordering::Acquire, |slots| {
                slots.checked_sub(1)
            })
            .map_err(|_| StoreFailure::Busy)?;
        Ok(Self(available))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        // A slot is never cloned. Its return cannot exceed the initial capacity.
        self.0.fetch_add(1, Ordering::Release);
    }
}
