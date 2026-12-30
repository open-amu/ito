//! The caller pulls changes directly from the durable log. Keeping the
//! runtime stream preserves its original capacity and acknowledgment order.

mod access;
mod delivery;
mod polling;
#[cfg(test)]
mod tests;

use crate::{ProfileClient, ProfileError, Shared, StatusUpdate};
use access::Access;
use delivery::Delivery;
pub use ito_ports::watch::Filter;
use ito_runtime::Watch;
pub use ito_runtime::watch::{Batch as Changes, Cursor, View};
use ito_sqlite::SqliteStore;
use std::{
    num::NonZeroU16,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// An owned delivery. The durable rows share storage with the queue until
/// acknowledgment. The caller can keep them even after dropping the stream.
#[derive(Debug)]
pub struct Batch {
    /// Apply and save even an empty list of changes, then acknowledge its cursor.
    pub durable: Option<Changes>,
    /// At most 64 latest observations per 250 ms. They may be dropped and
    /// never need acknowledgment. Ignore obsolete control versions.
    pub statuses: Vec<StatusUpdate>,
}

impl ProfileClient {
    /// Read one authorized view and its cursor together. On quota exhaustion
    /// use [Self::partition] and maintain each range independently. If
    /// capacity stays busy through the profile wait budget, retry later.
    pub fn snapshot(&self, filter: Filter) -> Result<View, ProfileError> {
        let watch = Watch::new(&*self.shared.store);
        let view = self
            .shared
            .call(|| Ok(watch.snapshot(self.scope, filter)?.into_view(self.scope)?))?;
        self.shared.ensure_open()?;
        Ok(view)
    }

    /// Start with `None`. Pass each returned range's upper bound for the next
    /// view, stopping at an unbounded range. Each view owns its rows.
    /// On `Busy` retry at the same lower bound.
    pub fn partition(&self, start: Option<ito_domain::TaskId>) -> Result<View, ProfileError> {
        let watch = Watch::new(&*self.shared.store);
        let view = self
            .shared
            .call(|| Ok(watch.partition(self.scope, start)?.into_view(self.scope)?))?;
        self.shared.ensure_open()?;
        Ok(view)
    }

    /// Resume from the last cursor saved with a complete view. Discard an
    /// expired cursor and read a fresh snapshot. The limit includes hidden rows.
    /// If all slots stay busy through the wait budget, retry with the same cursor.
    pub fn subscribe(
        &self,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Subscription, ProfileError> {
        let runtime = self.shared.call(|| {
            Ok(Watch::subscribe_shared(
                Arc::clone(&self.shared.store),
                Arc::clone(&self.shared.closing),
                self.scope,
                cursor,
                limit,
            )?)
        })?;
        self.shared.ensure_open()?;
        Ok(Subscription {
            shared: Arc::clone(&self.shared),
            cancellation: runtime.cancellation(),
            access: Mutex::new(Access::Idle(Stream {
                runtime,
                delivery: Delivery::default(),
                awaiting_delivery: false,
            })),
            scope: self.scope,
        })
    }
}

/// A caller-owned pull stream. It holds one of sixteen 1 MiB reservations
/// with at most four outstanding batches. Cancel or drop to release it.
/// While the profile is open, concurrent polling or acknowledgment returns
/// `Busy`. Shutdown interrupts event waits and takes precedence over `Busy`.
/// If a call unwinds, the stream is cancelled at the previously applied cursor.
///
/// ```
/// use ito_profile::{Cursor, Subscription};
/// fn resume_position(stream: &Subscription) -> Cursor { stream.last_applied() }
/// ```
///
/// ```
/// use ito_profile::{ProfileError, StatusUpdate, Subscription, View};
/// use std::time::Duration;
///
/// fn poll(
///     stream: &Subscription,
///     view: &mut View,
///     save: impl FnOnce(&View) -> Result<(), ProfileError>,
/// ) -> Result<Vec<StatusUpdate>, ProfileError> {
///     let Some(batch) = stream.next_batch(Duration::from_millis(250))? else {
///         return Ok(Vec::new());
///     };
///     let statuses = batch.statuses;
///     if let Some(durable) = batch.durable {
///         view.apply(&durable)?;
///         save(view)?;
///         stream.acknowledge(view.cursor())?;
///     }
///     Ok(statuses)
/// }
/// ```
///
/// ```compile_fail
/// use ito_profile::{ProfileClient, Subscription};
/// fn change_caller(stream: &mut Subscription, other: &ProfileClient) {
///     stream.scope = other.scope();
/// }
/// ```
pub struct Subscription {
    shared: Arc<Shared>,
    cancellation: ito_runtime::watch::Cancellation<'static, SqliteStore>,
    access: Mutex<Access>,
    scope: ito_ports::acceptance::Scope,
}

struct Stream {
    runtime: ito_runtime::watch::Subscription<'static, SqliteStore>,
    delivery: Delivery,
    // A busy visibility check can outlast the poll's deadline. Finish the
    // same delivery on the next call before scanning further.
    awaiting_delivery: bool,
}

impl Subscription {
    /// Wait for events for at most one second, capped by the timeout and by
    /// 250 ms while sessions are live. This does not bound database reads.
    /// Save durable changes before [Self::acknowledge].
    /// A busy read uses the same timeout. Retry this call on `Busy`.
    /// On disconnection resume at [Self::last_applied] if still authorized
    /// and retained. Live progress may be refreshed with [ProfileClient::task_view].
    pub fn next_batch(&self, timeout: Duration) -> Result<Option<Batch>, ProfileError> {
        self.with_stream(|stream| self.poll(stream, timeout))
    }

    /// Release the oldest saved batch. An out-of-order acknowledgment leaves
    /// the queue unchanged and can be retried in order. On `Busy` retry
    /// the same acknowledgment.
    pub fn acknowledge(&self, cursor: Cursor) -> Result<(), ProfileError> {
        self.with_stream(|stream| {
            self.shared
                .call(|| Ok(stream.runtime.acknowledge(self.scope, cursor)?))
        })
    }

    /// The last acknowledged position remains available even during a wait
    /// and after cancellation or disconnection.
    pub fn last_applied(&self) -> Cursor {
        self.access
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cursor()
    }

    /// Interrupt an event wait without joining it. A queued or running
    /// database read must finish even if the disk stalls. The call then returns
    /// `Cancelled` without delivering a batch or advancing [Self::last_applied].
    /// Profile shutdown takes precedence and returns `Closed`.
    /// An idle stream returns its slot now. An active call returns the slot
    /// as it exits. Repeated cancellation is harmless. Resume with a new
    /// subscription if needed.
    pub fn cancel(&self) {
        let mut access = self.access.lock().unwrap_or_else(PoisonError::into_inner);
        let active = matches!(*access, Access::Active(_));
        *access = Access::Cancelled(access.cursor());
        drop(access);
        if active {
            self.cancellation.cancel();
        }
    }
}
