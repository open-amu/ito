//! Authorized snapshots and resumable delivery use one durable sequence.
//! Samples carry no cursor and cannot change the durable projection.

mod capacity;
mod projection;

use alloc::vec::Vec;
use core::{num::NonZeroU16, time::Duration};

use ito_domain::TaskId;

use crate::{
    acceptance::Scope,
    store::{History, StoreFailure},
};

pub use capacity::{Capacity, Slot};
pub use projection::{CreationStage, Projection};

/// Upper bound on one materialization. Narrow the filter to fit.
pub const SNAPSHOT_ROWS: u16 = 4096;

/// One scan bounds rows examined, including invisible events.
pub const SCAN_ROWS: u16 = 1024;

/// Fixed retention charge per event, including the task revision index.
/// This bounds logical log size independently of SQLite page fragmentation.
pub const EVENT_BYTES: u64 = 128;

/// A filter may only narrow the authenticated principal's own tasks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    /// Every visible task, including removal tombstones.
    All,
    /// A single task, if visible.
    Task(TaskId),
}

impl Filter {
    /// Check filter membership after verifying ownership.
    pub fn includes(self, task: TaskId) -> bool {
        match self {
            Self::All => true,
            Self::Task(selected) => selected == task,
        }
    }
}

/// The caller owns these rows after a single short read transaction.
pub struct SnapshotRows {
    /// Immutable projections ordered by increasing task ID.
    pub rows: Vec<Projection>,
    /// Last committed sequence in the same read snapshot.
    pub high_water: u64,
    /// Host time at materialization, in positive UTC seconds.
    pub issued_at: u64,
}

/// A filtered scan can make progress without returning any visible events.
pub struct Scan {
    /// Visible changes in strictly increasing sequence order.
    pub changes: Vec<Projection>,
    /// Last sequence examined, including invisible events.
    pub scanned: u64,
}

/// Remove the oldest prefix until both budgets hold. A zero byte budget keeps no events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Retention {
    /// Maximum age in UTC seconds. Events at the deadline expire.
    pub seconds: u64,
    /// Maximum sum of [`EVENT_BYTES`] charges.
    pub bytes: u64,
}

/// A maintenance pass never waits for subscribers or deletes their receipts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pruned {
    /// Earliest cursor from which a complete suffix remains available.
    pub retained_after: u64,
    /// The work limit was reached. Schedule another bounded pass.
    pub more: bool,
}

/// Storage owns the notification source. Registration holds no database
/// transaction or queue slot, and a wakeup never proves a change committed.
/// Recheck grants and the active history on every data access.
pub trait WatchStore {
    /// The same counters must serve every endpoint on this profile.
    fn watch_capacity(&self) -> &Capacity;

    /// Read authorized rows and their high water atomically. Reject the
    /// entire snapshot if its size would exceed [`SNAPSHOT_ROWS`].
    fn snapshot(&self, scope: Scope, filter: Filter) -> Result<SnapshotRows, StoreFailure>;

    /// Recheck permission and the retained suffix before returning any
    /// previously materialized data. Return current positive UTC seconds.
    fn validate_cursor(&self, scope: Scope, scanned: u64) -> Result<u64, StoreFailure>;

    /// Read strictly after the supplied position. Reject an expired cursor.
    /// Do not exceed [`SCAN_ROWS`] even when the caller requests more.
    fn scan(
        &self,
        scope: Scope,
        filter: Filter,
        after: u64,
        limit: NonZeroU16,
    ) -> Result<Scan, StoreFailure>;

    /// Verify current ownership before disclosing transient progress.
    fn sample_visible(&self, scope: Scope, task: TaskId) -> Result<bool, StoreFailure>;

    /// Observe the current generation before reading. No cleanup is needed.
    fn register(&self) -> Result<u64, StoreFailure>;

    /// Wait at most one second, returning sooner on a changed generation.
    /// The caller must rescan even on timeout to repair missed notifications.
    fn wait(&self, registered: u64, timeout: Duration) -> Result<(), StoreFailure>;

    /// Interrupt a pending wait after local subscription cancellation.
    fn wake(&self);

    /// Host-only maintenance. Remove at most [`SCAN_ROWS`] events in one
    /// transaction. On an unknown outcome it is safe to repeat this policy.
    fn prune(&self, history: History, retention: Retention) -> Result<Pruned, StoreFailure>;
}
