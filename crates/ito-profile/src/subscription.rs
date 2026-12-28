//! The caller pulls changes directly from the durable log. Keeping the
//! runtime stream preserves its original capacity and acknowledgment order.

mod delivery;

use crate::{ProfileClient, ProfileError, Shared, StatusUpdate};
use delivery::Delivery;
pub use ito_ports::watch::Filter;
use ito_runtime::Watch;
pub use ito_runtime::watch::{Batch as Changes, Cursor, View};
use ito_sqlite::SqliteStore;
use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

/// A poll can advance the saved view, replace live observations, or both.
#[derive(Debug)]
pub struct Batch<'a> {
    /// Apply and save even an empty list of changes, then acknowledge its cursor.
    pub durable: Option<&'a Changes>,
    /// At most 64 latest observations per 250 ms. They may be dropped and
    /// never need acknowledgment. Ignore obsolete control versions.
    pub statuses: Vec<StatusUpdate>,
}

impl ProfileClient {
    /// Read one authorized view and its cursor together. On quota exhaustion
    /// use [Self::partition] and maintain each range independently.
    pub fn snapshot(&self, filter: Filter) -> Result<View, ProfileError> {
        self.shared.ensure_open()?;
        let watch = Watch::new(&*self.shared.store);
        let view = watch.snapshot(self.scope, filter)?.into_view(self.scope)?;
        self.shared.ensure_open()?;
        Ok(view)
    }

    /// Start with `None`. Pass each returned range's upper bound for the next
    /// view, stopping at an unbounded range. Each view owns its rows.
    pub fn partition(&self, start: Option<ito_domain::TaskId>) -> Result<View, ProfileError> {
        self.shared.ensure_open()?;
        let watch = Watch::new(&*self.shared.store);
        let view = watch.partition(self.scope, start)?.into_view(self.scope)?;
        self.shared.ensure_open()?;
        Ok(view)
    }

    /// Resume from the last cursor saved with a complete view. Discard an
    /// expired cursor and read a fresh snapshot. The limit includes hidden rows.
    pub fn subscribe(
        &self,
        cursor: Cursor,
        limit: NonZeroU16,
    ) -> Result<Subscription<'_>, ProfileError> {
        self.shared.ensure_open()?;
        let stream = Watch::new(&*self.shared.store)
            .subscribe(self.scope, cursor, limit)?
            .until_close(&self.shared.closing);
        self.shared.ensure_open()?;
        Ok(Subscription {
            shared: &self.shared,
            stream,
            delivery: Delivery::default(),
            scope: self.scope,
        })
    }
}

/// A caller-owned pull stream. It holds one of sixteen 1 MiB reservations
/// with at most four outstanding batches. Close or drop to release it.
/// Closing the profile interrupts a wait and invalidates idle subscriptions.
///
/// ```
/// use ito_profile::{Cursor, Subscription};
/// fn resume_position(stream: &Subscription<'_>) -> Cursor { stream.last_applied() }
/// ```
///
/// ```
/// use ito_profile::{ProfileError, StatusUpdate, Subscription, View};
/// use std::time::Duration;
///
/// fn poll(
///     stream: &mut Subscription<'_>,
///     view: &mut View,
///     save: impl FnOnce(&View) -> Result<(), ProfileError>,
/// ) -> Result<Vec<StatusUpdate>, ProfileError> {
///     let Some(batch) = stream.next_batch(Duration::from_millis(250))? else {
///         return Ok(Vec::new());
///     };
///     let statuses = batch.statuses;
///     if let Some(durable) = batch.durable {
///         view.apply(durable)?;
///         save(view)?;
///         stream.acknowledge(view.cursor())?;
///     }
///     Ok(statuses)
/// }
/// ```
///
/// ```compile_fail
/// use ito_profile::{ProfileClient, Subscription};
/// fn change_caller(stream: &mut Subscription<'_>, other: &ProfileClient) {
///     stream.scope = other.scope();
/// }
/// ```
pub struct Subscription<'a> {
    shared: &'a Shared,
    delivery: Delivery,
    stream: ito_runtime::watch::Subscription<'a, SqliteStore>,
    scope: ito_ports::acceptance::Scope,
}

impl Subscription<'_> {
    /// Wait at most one second, capped by the timeout and by 250 ms while
    /// sessions are live. Save durable changes before [Self::acknowledge].
    /// On disconnection resume at [Self::last_applied] if still authorized
    /// and retained. Live progress may be refreshed with [ProfileClient::task_view].
    pub fn next_batch(&mut self, timeout: Duration) -> Result<Option<Batch<'_>>, ProfileError> {
        let live = self.shared.playback.has_sessions();
        let wait = self
            .delivery
            .wait(timeout, live, &self.shared.parking.recent(), Instant::now());
        let next = self.stream.poll_batch(self.scope, wait);
        self.shared.ensure_open()?;
        let advanced = next?;
        let observations = self
            .delivery
            .take(&self.shared.parking.recent(), Instant::now());
        let mut statuses = Vec::new();
        let sampled = !observations.is_empty();
        if sampled {
            let keys: Vec<_> = observations.iter().map(|row| row.key).collect();
            let visible = self.stream.visible_statuses(self.scope, &keys);
            self.shared.ensure_open()?;
            let visible = visible?;
            let now = Instant::now();
            statuses.extend(
                observations
                    .into_iter()
                    .filter(|row| visible.contains(&row.key))
                    .map(|row| row.at(now)),
            );
        }
        let durable = if advanced {
            let pending = self.stream.latest_batch(self.scope);
            self.shared.ensure_open()?;
            pending?
        } else {
            None
        };
        if sampled {
            self.delivery.delivered(Instant::now());
        }
        if !advanced && statuses.is_empty() {
            return Ok(None);
        }
        Ok(Some(Batch { durable, statuses }))
    }

    /// Release the oldest saved batch. An out-of-order acknowledgment leaves
    /// the queue unchanged and can be retried in order.
    pub fn acknowledge(&mut self, cursor: Cursor) -> Result<(), ProfileError> {
        self.shared.ensure_open()?;
        Ok(self.stream.acknowledge(self.scope, cursor)?)
    }

    /// The last acknowledged position remains available on disconnect.
    pub fn last_applied(&self) -> Cursor {
        self.stream.last_applied()
    }

    /// Release buffered changes and the subscription slot immediately.
    pub fn close(&mut self) {
        self.stream.close();
    }
}
