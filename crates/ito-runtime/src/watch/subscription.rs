//! Register before reading, then rescan after every wakeup or timeout.
//! Only ordered acknowledgments release outstanding batches.

mod polling;
mod status;

use std::{
    collections::VecDeque,
    num::NonZeroU16,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Projection, SCAN_ROWS, Slot, WatchStore},
};

use super::{Batch, Cursor, closed};
use crate::ServiceError;

const MAX_BATCHES: usize = 4;
// Reserve space for a scan in flight and 64 KiB of headers and transient statuses.
const _: () = assert!(
    (MAX_BATCHES + 1) * SCAN_ROWS as usize * size_of::<Projection>() + 65536 <= 1024 * 1024
);

// A host can borrow both inputs for a scoped stream or share ownership
// of them. Both paths register, poll and acknowledge on the same store.
pub(super) enum Handle<'a, T> {
    Borrowed(&'a T),
    Shared(Arc<T>),
}

impl<T> Clone for Handle<'_, T> {
    fn clone(&self) -> Self {
        match self {
            Self::Borrowed(value) => Self::Borrowed(value),
            Self::Shared(value) => Self::Shared(Arc::clone(value)),
        }
    }
}

impl<T> Deref for Handle<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        match self {
            Self::Borrowed(value) => value,
            Self::Shared(value) => value,
        }
    }
}

/// One caller owns this stream. It can hold four unacknowledged batches
/// within its 1 MiB reservation. On overload, cancellation, revocation or
/// expiration it disconnects. Resume with
/// [`Self::last_applied`] if the original grant and cursor are still valid.
/// On a shared stream, a busy read leaves the queue intact. Retry that
/// stage before proceeding to the next batch.
/// Explicitly close the handle or drop it to return all resources.
pub struct Subscription<'a, S> {
    store: Handle<'a, S>,
    applied: Cursor,
    limit: NonZeroU16,
    cancelled: Arc<AtomicBool>,
    closing: Option<Handle<'a, AtomicBool>>,
    open: Option<Pending>,
}

struct Pending {
    batches: VecDeque<Batch>,
    // A timeout must not reissue an older unacknowledged batch.
    delivered: bool,
    // Release capacity only after dropping all queued changes.
    _slot: Slot,
}

/// A handle for interrupting a poll on another thread. It retains the same
/// borrowed or shared store handle and owns no slot or queue. Dropping it
/// releases that handle without cancelling the stream.
pub struct Cancellation<'a, S> {
    store: Handle<'a, S>,
    cancelled: Arc<AtomicBool>,
}

impl<S: WatchStore> Cancellation<'_, S> {
    /// Interrupt a pending wait. The owner releases its queue when the call
    /// returns or on the next operation. This never removes the task.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.store.wake();
    }
}

impl<'a, S: WatchStore> Subscription<'a, S> {
    pub(super) fn new(
        store: Handle<'a, S>,
        closing: Option<Handle<'a, AtomicBool>>,
        scope: Scope,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Self, ServiceError> {
        cursor.authorize(scope)?;
        let slot = store.watch_capacity().subscription()?;
        store.validate_cursor(scope, cursor.scanned())?;
        Ok(Self {
            store,
            applied: cursor,
            limit,
            cancelled: Arc::default(),
            closing,
            open: Some(Pending {
                _slot: slot,
                batches: VecDeque::with_capacity(MAX_BATCHES),
                delivered: false,
            }),
        })
    }

    /// Tie the stream to the profile lifetime as well as its own cancellation.
    /// Set the flag before calling [WatchStore::wake]. A poll checks it after
    /// registration and again on delivery. Idle handles release their slot on
    /// the next operation, explicit close or drop.
    pub fn until_close(mut self, closing: &'a AtomicBool) -> Self {
        self.closing = Some(Handle::Borrowed(closing));
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
            || self
                .closing
                .as_ref()
                .is_some_and(|signal| signal.load(Ordering::Acquire))
    }

    /// Obtain a cancellation handle before entering a blocking poll.
    pub fn cancellation(&self) -> Cancellation<'a, S> {
        Cancellation {
            store: self.store.clone(),
            cancelled: Arc::clone(&self.cancelled),
        }
    }

    /// Retained even on disconnect. Never skips unacknowledged changes.
    pub fn last_applied(&self) -> Cursor {
        self.applied
    }

    fn check_scope(&self, scope: Scope) -> Result<(), ServiceError> {
        if self.open.is_none() || self.is_cancelled() {
            return Err(closed());
        }
        Ok(self.applied.authorize(scope)?)
    }

    fn authorize(&self, scope: Scope) -> Result<(), ServiceError> {
        self.check_scope(scope)?;
        self.store.validate_cursor(scope, self.applied.scanned())?;
        Ok(())
    }

    // Managed callers can repeat a refused read before its deadline.
    // Borrowed subscribers disconnect on any read error as before.
    fn read_failure(&mut self, error: ServiceError) -> ServiceError {
        if !matches!(self.store, Handle::Shared(_))
            || !matches!(error, ServiceError::Storage(StoreFailure::Busy))
        {
            self.close();
        }
        error
    }

    fn validate(&mut self, scope: Scope) -> Result<(), ServiceError> {
        self.authorize(scope)
            .map_err(|error| self.read_failure(error))
    }

    /// Acknowledge exactly the oldest pending batch after saving its view.
    /// A duplicate of the last acknowledgment is harmless. An out-of-order
    /// acknowledgment changes nothing and should be retried in order.
    pub fn acknowledge(&mut self, scope: Scope, cursor: Cursor) -> Result<(), ServiceError> {
        self.validate(scope)?;
        if cursor == self.applied {
            return Ok(());
        }
        let pending = self.open.as_mut().ok_or_else(closed)?;
        if pending.batches.front().map(Batch::cursor) != Some(cursor) {
            return Err(StoreFailure::StalePlan.into());
        }
        pending.batches.pop_front();
        self.applied = cursor;
        Ok(())
    }

    /// Release all queued changes and the subscription slot immediately.
    /// Safe to call after cancellation or an earlier disconnect.
    pub fn close(&mut self) {
        self.open = None;
    }
}
