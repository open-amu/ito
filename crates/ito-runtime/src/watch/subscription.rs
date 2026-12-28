//! Register before reading, then rescan after every wakeup or timeout.
//! Only ordered acknowledgments release outstanding batches.

mod polling;

use std::{
    collections::VecDeque,
    num::NonZeroU16,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Projection, SCAN_ROWS, Slot, WatchStore},
};

use super::{Batch, Cursor, Sample, closed, sample::Samples};
use crate::ServiceError;

const MAX_BATCHES: usize = 4;
// Reserve space for a scan in flight and 64 KiB of headers and samples.
const _: () = assert!(
    (MAX_BATCHES + 1) * SCAN_ROWS as usize * size_of::<Projection>() + 65536 <= 1024 * 1024
);

/// One caller owns this stream. It can hold four unacknowledged batches
/// and 64 coalesced samples within its 1 MiB reservation. On overload,
/// cancellation, revocation or expiration it disconnects. Resume with
/// [`Self::last_applied`] if the original grant and cursor are still valid.
/// Explicitly close the handle or drop it to return all resources.
pub struct Subscription<'a, S> {
    store: &'a S,
    applied: Cursor,
    limit: NonZeroU16,
    cancelled: Arc<AtomicBool>,
    closing: Option<&'a AtomicBool>,
    open: Option<Pending<'a>>,
}

struct Pending<'a> {
    batches: VecDeque<Batch>,
    samples: Samples,
    // Release capacity only after dropping batches and samples.
    _slot: Slot<'a>,
}

/// A handle for interrupting a poll on another thread. It borrows the store,
/// owns no slot or queue and may be dropped without cancelling the stream.
pub struct Cancellation<'a, S> {
    store: &'a S,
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
    pub(super) fn new(store: &'a S, slot: Slot<'a>, cursor: Cursor, limit: NonZeroU16) -> Self {
        Self {
            store,
            applied: cursor,
            limit,
            cancelled: Arc::default(),
            closing: None,
            open: Some(Pending {
                _slot: slot,
                batches: VecDeque::with_capacity(MAX_BATCHES),
                samples: Samples::default(),
            }),
        }
    }

    /// Tie the stream to the profile lifetime as well as its own cancellation.
    /// Set the flag before calling [WatchStore::wake]. A poll checks it after
    /// registration and again on delivery. Idle handles release their slot on
    /// the next operation, explicit close or drop.
    pub fn until_close(mut self, closing: &'a AtomicBool) -> Self {
        self.closing = Some(closing);
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
            || self
                .closing
                .is_some_and(|signal| signal.load(Ordering::Acquire))
    }

    /// Obtain a cancellation handle before entering a blocking poll.
    pub fn cancellation(&self) -> Cancellation<'a, S> {
        Cancellation {
            store: self.store,
            cancelled: Arc::clone(&self.cancelled),
        }
    }

    /// Retained even on disconnect. Never skips unacknowledged changes.
    pub fn last_applied(&self) -> Cursor {
        self.applied
    }

    fn authorize(&self, scope: Scope) -> Result<(), ServiceError> {
        if self.open.is_none() || self.is_cancelled() {
            return Err(closed());
        }
        self.applied.authorize(scope)?;
        self.store.validate_cursor(scope, self.applied.scanned())?;
        Ok(())
    }

    fn validate(&mut self, scope: Scope) -> Result<(), ServiceError> {
        if let Err(error) = self.authorize(scope) {
            self.close();
            return Err(error);
        }
        Ok(())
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

    /// Offer a transient host observation. Invisible tasks are discarded.
    /// Coalesce per task and evict oldest samples before durable changes.
    pub fn offer(&mut self, scope: Scope, sample: Sample) -> Result<(), ServiceError> {
        self.validate(scope)?;
        if !self.applied.filter().includes(sample.task) {
            return Ok(());
        }
        match self.store.sample_visible(scope, sample.task) {
            Ok(true) => self.open.as_mut().ok_or_else(closed)?.samples.offer(sample),
            Ok(false) => {}
            Err(error) => {
                self.close();
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// Transfer at most 64 current samples every 250 ms of host monotonic
    /// time. Neither this response nor its loss advances the replay cursor.
    pub fn samples(&mut self, scope: Scope, now: Duration) -> Result<Vec<Sample>, ServiceError> {
        self.validate(scope)?;
        Ok(self.open.as_mut().ok_or_else(closed)?.samples.take(now))
    }

    /// Release all queued changes and the subscription slot immediately.
    /// Safe to call after cancellation or an earlier disconnect.
    pub fn close(&mut self) {
        self.open = None;
    }
}
