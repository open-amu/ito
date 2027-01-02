//! Paging outlives the read transaction, never its grant, cursor or deadline.

use std::num::NonZeroU16;

use ito_ports::{
    acceptance::Scope,
    store::StoreFailure,
    watch::{Filter, PAGE_ROWS, Projection, SNAPSHOT_ROWS, Slot, SnapshotRows, WatchStore},
};

use super::{Cursor, View, closed};
use crate::ServiceError;

const LIFETIME_SECONDS: u64 = 30;

pub(super) fn check_age(issued_at: u64, now: u64) -> Result<(), ServiceError> {
    let age = now
        .checked_sub(issued_at)
        .ok_or(StoreFailure::ClockRegression)?;
    if age >= LIFETIME_SECONDS {
        return Err(StoreFailure::CursorExpired.into());
    }
    Ok(())
}

/// A caller-owned immutable snapshot valid for thirty seconds. At most four
/// snapshots of [`SNAPSHOT_ROWS`] rows coexist per profile. Finish, close or
/// drop the handle to release its slot. An invalid page request closes it.
pub struct Snapshot<'a, S> {
    store: &'a S,
    cursor: Cursor,
    open: Option<Materialization>,
}

struct Materialization {
    rows: Vec<Projection>,
    offset: usize,
    issued_at: u64,
    // Release capacity only after dropping the rows.
    _slot: Slot,
}

impl<'a, S: WatchStore> Snapshot<'a, S> {
    pub(super) fn new(
        store: &'a S,
        slot: Slot,
        scope: Scope,
        filter: Filter,
        rows: SnapshotRows,
    ) -> Result<Self, ServiceError> {
        if rows.rows.len() > usize::from(SNAPSHOT_ROWS) {
            return Err(StoreFailure::QuotaExceeded.into());
        }
        Ok(Self {
            store,
            cursor: Cursor::new(scope, filter, rows.high_water),
            open: Some(Materialization {
                _slot: slot,
                rows: rows.rows,
                offset: 0,
                issued_at: rows.issued_at,
            }),
        })
    }

    fn validate(&self, scope: Scope) -> Result<(), ServiceError> {
        let open = self.open.as_ref().ok_or_else(closed)?;
        self.cursor.authorize(scope)?;
        let now = self.store.validate_cursor(scope, self.cursor.scanned())?;
        check_age(open.issued_at, now)
    }

    /// Return up to [`PAGE_ROWS`] immutable rows, or an empty slice when complete.
    /// Copy or apply the page before requesting another. Discard partial
    /// results on error and acquire a fresh authorized snapshot.
    pub fn next_page(
        &mut self,
        scope: Scope,
        limit: NonZeroU16,
    ) -> Result<&[Projection], ServiceError> {
        if let Err(error) = self.validate(scope) {
            self.close();
            return Err(error);
        }
        let open = self.open.as_mut().ok_or_else(closed)?;
        let start = open.offset;
        let end = start
            .checked_add(usize::from(limit.get().min(PAGE_ROWS)))
            .ok_or(StoreFailure::OutOfRange)?;
        open.offset = end.min(open.rows.len());
        Ok(&open.rows[start..open.offset])
    }

    /// Obtain a resume position only after consuming all pages. An early
    /// finish discards the incomplete materialization and requires a restart.
    pub fn finish(self, scope: Scope) -> Result<Cursor, ServiceError> {
        self.validate(scope)?;
        let open = self.open.ok_or_else(closed)?;
        if open.offset != open.rows.len() {
            return Err(StoreFailure::CursorExpired.into());
        }
        Ok(self.cursor)
    }

    /// Transfer the whole snapshot directly into a local client replica.
    /// The replica retains no engine slot and no database transaction.
    pub fn into_view(self, scope: Scope) -> Result<View, ServiceError> {
        self.validate(scope)?;
        Ok(View::new(self.cursor, self.open.ok_or_else(closed)?.rows))
    }

    /// Discard partial results and return the reserved slot immediately.
    pub fn close(&mut self) {
        self.open = None;
    }
}
