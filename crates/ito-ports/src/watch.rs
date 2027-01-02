//! Authorized snapshots and resumable delivery use one durable sequence.
//! Transient statuses carry no cursor and cannot change the durable projection.

mod capacity;
mod filter;
mod projection;

use alloc::vec::Vec;
use core::{num::NonZeroU16, time::Duration};

use ito_domain::{ControlVersion, ExecutionId, Revision, Task, TaskId};

use crate::{
    acceptance::Scope,
    store::{History, StoreFailure},
};

pub use capacity::{Capacity, Slot};
pub use filter::{Filter, TaskRange};
pub use projection::{CreationStage, Projection};

/// Maximum rows returned at once, also the target size of an independent
/// task ID partition. Partitions leave room for new tasks during replay.
pub const PAGE_ROWS: u16 = 4096;

/// Maximum number of snapshot credits available to one open profile.
pub const SNAPSHOTS: usize = 4;
/// Maximum inline public row storage charged to one snapshot credit.
pub const SNAPSHOT_BYTES: usize = 1024 * 1024;

/// One immutable materialization or client replica. A complete view can
/// span several pages but never more than 1 MiB of public row data.
pub const SNAPSHOT_ROWS: u16 = (SNAPSHOT_BYTES / size_of::<Projection>()) as u16;
const _: () = assert!(SNAPSHOT_ROWS > PAGE_ROWS);
const _: () = assert!(SNAPSHOT_ROWS as usize * size_of::<Projection>() <= 1024 * 1024);

/// One scan bounds rows examined, including invisible events.
pub const SCAN_ROWS: u16 = 1024;

/// Maximum number of transient observations checked in a single read.
pub const STATUS_ROWS: usize = 64;

/// An observation can describe only the current revision on its own writer.
/// These identifiers alone grant no access and never go into the replay log.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatusKey {
    /// Task within this profile.
    pub task: TaskId,
    /// Execution that supplied the observation.
    pub execution: ExecutionId,
    /// Accepted intent when the observation was made.
    pub control_version: ControlVersion,
    /// A seal can supersede the sample without a change of writer or intent.
    pub revision: Revision,
}

impl From<&Task> for StatusKey {
    fn from(task: &Task) -> Self {
        Self {
            task: task.execution().task,
            execution: task.execution().id,
            control_version: task.control_version(),
            revision: task.revision(),
        }
    }
}

/// Public facts read together for a visible observation. The row's sequence
/// identifies its revision and does not advance a subscription cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VisibleStatus {
    /// Exact observation the caller can match to its sample.
    pub key: StatusKey,
    /// The authorized projection of the same revision.
    pub record: Projection,
}

/// Fixed retention charge per event, including the task revision index.
/// This bounds logical log size independently of SQLite page fragmentation.
pub const EVENT_BYTES: u64 = 128;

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

    /// Check a grant before reserving a subscription with no prior cursor.
    /// Every subsequent read must still check the same grant.
    fn check_grant(&self, scope: Scope) -> Result<(), StoreFailure>;

    /// Read one task and its public projection in the same transaction.
    /// Missing tasks and tasks owned by another principal both return None.
    /// The sequence names this revision even after its event was pruned.
    fn current(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<(Task, Projection)>, StoreFailure>;

    /// Read authorized rows and their high water atomically. Reject the
    /// entire snapshot if its size would exceed [`SNAPSHOT_ROWS`].
    fn snapshot(&self, scope: Scope, filter: Filter) -> Result<SnapshotRows, StoreFailure>;

    /// Read at most [`PAGE_ROWS`] visible tasks in this half-open range.
    /// Begin at its inclusive lower bound. Return the first excluded visible ID, if any, from
    /// the same transaction. The unbounded tail also covers future IDs.
    fn partition(
        &self,
        scope: Scope,
        range: TaskRange,
    ) -> Result<(SnapshotRows, Option<TaskId>), StoreFailure>;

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

    /// Check the grant, retained cursor and up to [`STATUS_ROWS`] keys in
    /// one read. Return only active executions matching their task, current
    /// intent, revision, principal and filter. Pair each with its current
    /// projection and coalesce by last matching position.
    fn visible_statuses(
        &self,
        scope: Scope,
        filter: Filter,
        scanned: u64,
        keys: &[StatusKey],
    ) -> Result<Vec<VisibleStatus>, StoreFailure>;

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
