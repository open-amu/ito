//! A profile has one shared subscription service. A slow subscriber holds
//! neither a read transaction nor a slot in the command scheduler.

mod replay;
mod sample;
mod snapshot;
mod subscription;

use std::num::NonZeroU16;

use ito_ports::{
    acceptance::Scope,
    store::{History, StoreFailure},
    watch::{Filter, Pruned, Retention, WatchStore},
};

use crate::ServiceError;
pub use replay::{Batch, Cursor, View};
pub use sample::Sample;
pub use snapshot::Snapshot;
pub use subscription::{Cancellation, Subscription};

/// Share one instance across all sessions for this open profile. It owns no
/// worker or notification queue. Callers close each snapshot or subscription
/// before dropping the service. Closing the store interrupts pending waits.
///
/// One profile admits four snapshots and sixteen subscriptions. Each stream
/// reserves its full 1 MiB share of the 16 MiB delivery budget up front.
pub struct Watch<'a, S> {
    store: &'a S,
}

impl<'a, S: WatchStore> Watch<'a, S> {
    /// Borrow the profile's shared budget independently of command and file traffic.
    pub fn new(store: &'a S) -> Self {
        Self { store }
    }

    /// Materialize a complete authorized view in a short read transaction.
    /// Narrow the filter on quota exhaustion. Busy callers should wait for
    /// another snapshot to finish before retrying.
    pub fn snapshot(&self, scope: Scope, filter: Filter) -> Result<Snapshot<'_, S>, ServiceError> {
        let slot = self.store.watch_capacity().snapshot()?;
        let rows = self.store.snapshot(scope, filter)?;
        Snapshot::new(self.store, slot, scope, filter, rows)
    }

    /// Resume only from a cursor saved together with its projection. A stale
    /// grant, restored history or pruned cursor requires a fresh snapshot.
    /// The batch limit counts examined rows, including invisible events.
    pub fn subscribe(
        &self,
        scope: Scope,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Subscription<'_, S>, ServiceError> {
        cursor.authorize(scope)?;
        let slot = self.store.watch_capacity().subscription()?;
        self.store.validate_cursor(scope, cursor.scanned())?;
        Ok(Subscription::new(self.store, slot, cursor, limit))
    }

    /// Run one host maintenance pass. Repeat on a later turn while more
    /// work is due. Repeating after a lost reply preserves the same policy.
    pub fn prune(&self, history: History, retention: Retention) -> Result<Pruned, ServiceError> {
        Ok(self.store.prune(history, retention)?)
    }
}

fn closed() -> ServiceError {
    StoreFailure::Closed.into()
}
