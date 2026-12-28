//! The caller pulls changes directly from the durable log. Keeping the
//! runtime stream preserves its original capacity and acknowledgment order.

use crate::{ProfileClient, ProfileError, Shared};
pub use ito_ports::watch::Filter;
use ito_runtime::Watch;
pub use ito_runtime::watch::{Batch, Cursor, View};
use ito_sqlite::SqliteStore;
use std::{num::NonZeroU16, time::Duration};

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
/// ```compile_fail
/// use ito_profile::{ProfileClient, Subscription};
/// fn change_caller(stream: &mut Subscription<'_>, other: &ProfileClient) {
///     stream.scope = other.scope();
/// }
/// ```
pub struct Subscription<'a> {
    shared: &'a Shared,
    stream: ito_runtime::watch::Subscription<'a, SqliteStore>,
    scope: ito_ports::acceptance::Scope,
}

impl Subscription<'_> {
    /// Wait at most one second or the supplied timeout, whichever is shorter.
    /// A batch with no visible rows can still advance the cursor. Save it with
    /// the updated view before calling [Self::acknowledge].
    pub fn next_batch(&mut self, timeout: Duration) -> Result<Option<&Batch>, ProfileError> {
        let next = self.stream.next_batch(self.scope, timeout);
        self.shared.ensure_open()?;
        Ok(next?)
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
