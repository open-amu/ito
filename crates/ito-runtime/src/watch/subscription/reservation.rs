//! Keep one grant, cancellation signal and slot through a complete list
//! rebuild. Only a successful last validation can issue a cursor.

mod delivery;
mod pages;
pub use delivery::ListRows;

use super::{Cancellation, Cursor, Handle, Slot, Subscription, WatchStore, closed};
use crate::ServiceError;
use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Filter, Projection},
};
use std::{
    num::NonZeroU16,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// A shared stream before it has a complete view. It owns one of the
/// sixteen subscription slots. Drop it to return that slot, or move the
/// credit into a subscription with [Self::snapshot]. A cancellation
/// handle interrupts the build between reads and follows it into replay.
///
/// ```
/// use ito_runtime::watch::Reservation;
/// fn release<S>(start: Reservation<'_, S>) { drop(start); }
/// ```
/// ```compile_fail
/// use ito_runtime::watch::Reservation;
/// fn duplicate<S>(start: Reservation<'_, S>) { drop(start); drop(start); }
/// ```
pub struct Reservation<'a, S> {
    store: Handle<'a, S>,
    closing: Option<Handle<'a, AtomicBool>>,
    cancelled: Arc<AtomicBool>,
    scope: Scope,
    filter: Filter,
    limit: NonZeroU16,
    slot: Result<Slot, ServiceError>,
}

impl<'a, S: WatchStore> Reservation<'a, S> {
    pub(in crate::watch) fn new(
        store: Arc<S>,
        closing: Arc<AtomicBool>,
        scope: Scope,
        filter: Filter,
    ) -> Result<Self, ServiceError> {
        store.check_grant(scope)?;
        let slot = store.watch_capacity().subscription()?;
        Ok(Self {
            store: Handle::Shared(store),
            closing: Some(Handle::Shared(closing)),
            cancelled: Arc::default(),
            scope,
            filter,
            limit: NonZeroU16::MAX,
            slot: Ok(slot),
        })
    }

    fn check(&self) -> Result<(), ServiceError> {
        self.slot.as_ref().map_err(|error| *error)?;
        if self.cancelled.load(Ordering::Acquire)
            || self
                .closing
                .as_ref()
                .is_some_and(|signal| signal.load(Ordering::Acquire))
        {
            return Err(closed());
        }
        Ok(())
    }

    /// The same signal interrupts a later poll, including after another rebuild.
    pub fn cancellation(&self) -> Cancellation<'a, S> {
        Cancellation {
            store: self.store.clone(),
            cancelled: self.cancelled.clone(),
        }
    }

    /// Assemble one caller-owned list at the final page's watermark. Build
    /// each row from its projection and look that same projection up during
    /// replay. Both functions run outside store reads. Inline rows share the
    /// four 1 MiB snapshot credits until delivery. Narrow the filter if the
    /// list exceeds that budget. Retry a busy or expired build in place.
    /// No partial rows escape. Success consumes this reservation.
    pub fn snapshot<T>(
        &mut self,
        scope: Scope,
        project: fn(Projection) -> T,
        record: fn(&T) -> &Projection,
    ) -> Result<(ListRows<T>, Subscription<'a, S>), ServiceError> {
        if scope != self.scope {
            return Err(StoreFailure::Unauthorized.into());
        }
        let result = self
            .check()
            .and_then(|()| self.materialize(project, record))
            .and_then(|rows| self.check().map(|()| rows));
        let rows = result.inspect_err(|error| {
            if !matches!(
                error,
                ServiceError::Storage(StoreFailure::Busy | StoreFailure::CursorExpired)
            ) {
                self.slot = Err(*error);
            }
        })?;
        let stream = Subscription::start(
            self.store.clone(),
            self.closing.clone(),
            rows.cursor,
            self.limit,
            self.cancelled.clone(),
            std::mem::replace(&mut self.slot, Err(closed()))?,
        );
        Ok((rows, stream))
    }
}

impl<'a, S: WatchStore> Subscription<'a, S> {
    /// Abandon queued changes and transfer the original grant, filter,
    /// cancellation and credit to a fresh snapshot. The old stream closes.
    /// A disconnected or cancelled stream cannot supply a reservation.
    pub fn rebuild(&mut self) -> Result<Reservation<'a, S>, ServiceError> {
        if self.is_cancelled() {
            self.close();
            return Err(closed());
        }
        let pending = self.open.take().ok_or_else(closed)?;
        Ok(Reservation {
            store: self.store.clone(),
            closing: self.closing.clone(),
            cancelled: self.cancelled.clone(),
            scope: self.applied.scope(),
            filter: self.applied.filter(),
            limit: self.limit,
            slot: Ok(pending._slot),
        })
    }
}
