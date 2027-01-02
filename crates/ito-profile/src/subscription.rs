//! A managed stream owns its replay position. Reopening a profile or
//! changing a grant always starts with a complete authorized list.

mod access;
mod delivery;
mod polling;
#[cfg(test)]
mod tests;

use crate::{ProfileClient, ProfileError, Shared, TaskView};
use access::Access;
use delivery::Delivery;
pub use ito_ports::watch::Filter;
use ito_runtime::{
    Watch,
    watch::{self, Cursor},
};
use ito_sqlite::SqliteStore;
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// An owned delivery. Apply the rows in order before requesting more.
/// A status change can replace a row without changing its revision.
#[derive(Debug, Eq, PartialEq)]
pub enum ListUpdate {
    /// Replace the whole list, including when the new list is empty.
    Full(Vec<TaskView>),
    /// Overwrite by task ID in this order. A task can change more than
    /// once. A released task remains visible as a tombstone.
    Changed(Vec<TaskView>),
}

impl ProfileClient {
    /// Follow one principal's visible tasks. The first [Subscription::next]
    /// builds the list. On a busy reservation, try again. A new grant
    /// requires a new subscription even for the same principal.
    pub fn subscribe(&self, filter: Filter) -> Result<Subscription, ProfileError> {
        let start = self.shared.call(|| {
            Ok(Watch::reserve_shared(
                Arc::clone(&self.shared.store),
                Arc::clone(&self.shared.closing),
                self.scope,
                filter,
            )?)
        })?;
        self.shared.ensure_open()?;
        Ok(Subscription {
            shared: Arc::clone(&self.shared),
            cancellation: start.cancellation(),
            access: Mutex::new(Access::Idle(Box::new(Stream {
                source: Source::Fresh(start),
                delivery: Delivery::default(),
            }))),
            scope: self.scope,
        })
    }
}

/// A caller-owned pull stream. It holds one of sixteen 1 MiB reservations
/// and queues at most one durable batch. A full list uses up to four
/// 1 MiB snapshot credits during construction. The caller owns returned
/// rows until drop. Cancel or drop the subscription to release its slot.
/// An unwinding poll cancels it. No background polling thread is started.
///
/// ```
/// use ito_profile::{Filter, ListUpdate, ProfileClient, ProfileError, TaskView};
/// use std::time::Duration;
/// fn follow(client: &ProfileClient, mut show: impl FnMut(TaskView)) -> Result<(), ProfileError> {
///     let list = client.subscribe(Filter::All)?;
///     if let Some(ListUpdate::Full(rows)) = list.next(Duration::from_secs(1))? {
///         for task in rows { show(task); }
///     }
///     Ok(())
/// }
/// ```
/// ```compile_fail
/// use ito_profile::{ProfileClient, Subscription};
/// fn change_caller(stream: &mut Subscription, other: &ProfileClient) {
///     stream.scope = other.scope();
/// }
/// ```
pub struct Subscription {
    shared: Arc<Shared>,
    cancellation: watch::Cancellation<'static, SqliteStore>,
    access: Mutex<Access>,
    scope: ito_ports::acceptance::Scope,
}

struct Stream {
    source: Source,
    delivery: Delivery,
}

type Runtime = watch::Subscription<'static, SqliteStore>;

enum Source {
    Fresh(watch::Reservation<'static, SqliteStore>),
    Following(Runtime, Poll),
}

enum Poll {
    Ready,
    // A refused visibility check must retry the same queued change.
    Queued,
    Delivered(Cursor),
}

impl Stream {
    fn cursor(&self) -> Option<Cursor> {
        match &self.source {
            Source::Fresh(_) => None,
            Source::Following(runtime, _) => Some(runtime.last_applied()),
        }
    }
}

impl Subscription {
    /// Calling again acknowledges the previous update. The first call
    /// and any rebuild after pruning return a full list. Otherwise apply
    /// changed rows or poll again on `None`. Concurrent waits return
    /// `Busy`. Retry a busy read on the same stream. Narrow the filter
    /// on `QuotaExceeded`. A new authorization requires a new stream.
    /// Waiting for events is capped at one second, or 250 ms with active
    /// sessions. Individual database reads can outlast the timeout.
    pub fn next(&self, timeout: Duration) -> Result<Option<ListUpdate>, ProfileError> {
        self.with_stream(|stream| {
            let mut update = self.poll(stream, timeout)?;
            if let Some(ListUpdate::Full(rows) | ListUpdate::Changed(rows)) = &mut update {
                crate::status::current_network(&self.shared, rows);
            }
            Ok(update)
        })
    }

    /// Interrupt an event wait without joining it. An outstanding database
    /// read must finish. Cancellation discards the result. Profile shutdown
    /// takes precedence and returns `Closed`. An idle stream releases its
    /// slot now. An active call releases it on exit. Repeat safely.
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
