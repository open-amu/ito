//! A receipt is never a replay cursor. Progress belongs to a specific
//! authorized view and advances over invisible events as well.

use std::{collections::BTreeSet, sync::Arc};

use ito_domain::TaskId;
use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Filter, Projection, SNAPSHOT_ROWS, Scan},
};

use crate::ServiceError;

/// Issued by a completed snapshot or scanned batch. Never advance it directly
/// to a command receipt, which would skip intervening tasks.
///
/// ```
/// use ito_runtime::watch::Cursor;
/// fn position(cursor: Cursor) -> u64 { cursor.scanned() }
/// ```
///
/// ```compile_fail
/// use ito_runtime::watch::Cursor;
/// fn position(mut cursor: Cursor) -> u64 {
///     cursor.scanned = 42;
///     cursor.scanned()
/// }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cursor {
    scope: Scope,
    filter: Filter,
    scanned: u64,
}

impl Cursor {
    pub(super) fn new(scope: Scope, filter: Filter, scanned: u64) -> Self {
        Self {
            scope,
            filter,
            scanned,
        }
    }

    /// Last examined sequence, even for a batch without visible events.
    pub fn scanned(self) -> u64 {
        self.scanned
    }

    pub(super) fn scope(self) -> Scope {
        self.scope
    }

    pub(super) fn authorize(self, scope: Scope) -> Result<(), StoreFailure> {
        if scope.epoch != self.scope.epoch {
            return Err(StoreFailure::WrongEpoch);
        }
        if scope != self.scope {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }

    /// Exact selection bound to this position. An independently replayed
    /// range retains its original boundaries even as new tasks arrive.
    pub fn filter(self) -> Filter {
        self.filter
    }
}

/// One immutable result. Persist its cursor with the applied changes before
/// acknowledging it. Each clone shares the original immutable scan. After
/// acknowledgment or disconnection only the caller's copies retain the rows.
#[derive(Clone, Debug)]
pub struct Batch {
    after: Cursor,
    next: Cursor,
    // Keep the scan's allocation intact when the caller takes ownership.
    changes: Arc<Vec<Projection>>,
}

impl Batch {
    pub(super) fn new(after: Cursor, scan: Scan) -> Self {
        Self {
            after,
            next: Cursor {
                scanned: scan.scanned,
                ..after
            },
            changes: Arc::new(scan.changes),
        }
    }

    /// Visible revisions in sequence order. Removed tasks remain tombstones.
    pub fn changes(&self) -> &[Projection] {
        &self.changes
    }

    /// Save even when [`Self::changes`] is empty.
    pub fn cursor(&self) -> Cursor {
        self.next
    }
}

/// Bounded local replica. Discard and rebuild after loss of the paired cursor,
/// grant changes or expiration. The client owns this data independently of
/// subscription queues and may drop it without affecting the engine.
#[derive(Debug, Eq, PartialEq)]
pub struct View {
    rows: Vec<Projection>,
    cursor: Cursor,
}

impl View {
    pub(super) fn new(cursor: Cursor, rows: Vec<Projection>) -> Self {
        Self { rows, cursor }
    }

    /// The last successfully applied position for reconnecting.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// Latest visible revisions, including tombstones, ordered by task.
    pub fn rows(&self) -> &[Projection] {
        &self.rows
    }

    /// Advance rows and position together. Replayed sequences and older
    /// revisions cannot overwrite newer facts. A gap requires replay from
    /// the saved cursor. On quota exhaustion narrow the snapshot filter.
    pub fn apply(&mut self, batch: &Batch) -> Result<(), ServiceError> {
        batch.after.authorize(self.cursor.scope)?;
        if batch.after.filter != self.cursor.filter || batch.after.scanned > self.cursor.scanned {
            return Err(StoreFailure::CursorExpired.into());
        }
        if batch.next.scanned <= self.cursor.scanned {
            return Ok(());
        }
        let unseen = batch
            .changes()
            .iter()
            .filter(|change| change.sequence.get() > self.cursor.scanned);
        // Check growth before touching a row. Ordinary updates never need
        // a second copy of the full replica or even a set of incoming IDs.
        let free = usize::from(SNAPSHOT_ROWS) - self.rows.len();
        if batch.changes().len() > free {
            let additions: BTreeSet<_> = unseen
                .clone()
                .filter(|change| position(&self.rows, change.task).is_err())
                .map(|change| change.task.get())
                .collect();
            if additions.len() > free {
                return Err(StoreFailure::QuotaExceeded.into());
            }
        }
        for change in unseen {
            match position(&self.rows, change.task) {
                Ok(index) => {
                    if self.rows[index].revision.get() < change.revision.get() {
                        self.rows[index] = change.clone();
                    }
                }
                Err(index) => {
                    let maximum = usize::from(SNAPSHOT_ROWS);
                    if self.rows.len() == self.rows.capacity() && self.rows.len() > maximum / 2 {
                        self.rows.reserve_exact(maximum - self.rows.len());
                    }
                    self.rows.insert(index, change.clone());
                }
            }
        }
        self.cursor = batch.next;
        Ok(())
    }
}

fn position(rows: &[Projection], task: TaskId) -> Result<usize, usize> {
    rows.binary_search_by_key(&task.get(), |row| row.task.get())
}

#[cfg(test)]
mod tests;
