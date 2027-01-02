//! A profile has one shared subscription service. A slow subscriber holds
//! neither a read transaction nor a slot in the command scheduler.

mod replay;
mod snapshot;
mod subscription;

use std::{
    num::NonZeroU16,
    sync::{Arc, atomic::AtomicBool},
};

use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::Scope,
    store::{History, StoreFailure},
    watch::{Filter, PAGE_ROWS, Projection, Pruned, Retention, TaskRange, WatchStore},
};

use crate::ServiceError;
pub use replay::{Batch, Cursor, View};
pub use snapshot::Snapshot;
use subscription::Handle;
pub use subscription::{Cancellation, ListRows, Reservation, Subscription};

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

    /// Pair a visible task with its exact public revision. The caller can
    /// match local observations to its execution without publishing the
    /// execution itself. This read neither issues nor advances a cursor.
    pub fn current(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<(Task, Projection)>, ServiceError> {
        Ok(self.store.current(scope, task)?)
    }

    /// Materialize a complete authorized view in a short read transaction.
    /// Use [`Self::partition`] on quota exhaustion. Busy callers should wait for
    /// another snapshot to finish before retrying.
    pub fn snapshot(&self, scope: Scope, filter: Filter) -> Result<Snapshot<'_, S>, ServiceError> {
        let slot = self.store.watch_capacity().snapshot()?;
        let rows = self.store.snapshot(scope, filter)?;
        Snapshot::new(self.store, slot, scope, filter, rows)
    }

    /// Start at `None` to discover bounded views without guessing task IDs.
    /// After finishing each snapshot, pass the [`Filter::Range`] end from
    /// [`Cursor::filter`] as the next start. Stop at an unbounded end.
    ///
    /// Save and replay each range with its own cursor. Separate ranges can
    /// have different watermarks and cannot form a single atomic snapshot.
    /// On expiration rebuild the exact range via [`Self::snapshot`].
    pub fn partition(
        &self,
        scope: Scope,
        start: Option<TaskId>,
    ) -> Result<Snapshot<'_, S>, ServiceError> {
        let slot = self.store.watch_capacity().snapshot()?;
        let (rows, end) = self.store.partition(
            scope,
            TaskRange::new(start, None).ok_or(StoreFailure::OutOfRange)?,
        )?;
        let range = TaskRange::new(start, end).ok_or(StoreFailure::Corrupt)?;
        if rows.rows.len() > usize::from(PAGE_ROWS) {
            return Err(StoreFailure::QuotaExceeded.into());
        }
        Snapshot::new(self.store, slot, scope, Filter::Range(range), rows)
    }

    /// Resume only from a cursor saved together with its projection. A stale
    /// grant, restored history or pruned cursor requires a fresh snapshot.
    /// The batch limit counts examined rows, including invisible events.
    pub fn subscribe(
        &self,
        scope: Scope,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Subscription<'a, S>, ServiceError> {
        Subscription::new(Handle::Borrowed(self.store), None, scope, cursor, limit)
    }

    /// Resume a stream that can outlive the calling endpoint. It retains the
    /// store and one of its sixteen slots, under the same rules as [Self::subscribe].
    /// Set the closing flag before [WatchStore::wake] to interrupt all waits.
    /// Drop or close the stream to release its queue and slot.
    pub fn subscribe_shared(
        store: Arc<S>,
        closing: Arc<AtomicBool>,
        scope: Scope,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Subscription<'static, S>, ServiceError> {
        Subscription::new(
            Handle::Shared(store),
            Some(Handle::Shared(closing)),
            scope,
            cursor,
            limit,
        )
    }

    /// Reserve a shared subscription before its first complete list. The
    /// caller can cancel or drop the reservation without starting a poll.
    /// A busy reservation can be retried with the same grant.
    pub fn reserve_shared(
        store: Arc<S>,
        closing: Arc<AtomicBool>,
        scope: Scope,
        filter: Filter,
    ) -> Result<Reservation<'static, S>, ServiceError> {
        Reservation::new(store, closing, scope, filter)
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
