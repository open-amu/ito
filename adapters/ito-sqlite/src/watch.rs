//! A notification is only a hint. Readers always consult the durable log.

mod event;
mod read;
mod retention;
mod signal;
mod status;

use std::{num::NonZeroU16, time::Duration};

use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::Scope,
    store::{History, StoreFailure},
    watch::{
        Capacity, Filter, PAGE_ROWS, Projection, Pruned, Retention, SNAPSHOT_ROWS, Scan,
        SnapshotRows, StatusKey, TaskRange, VisibleStatus, WatchStore,
    },
};
use rusqlite::Connection;

use crate::{SqliteStore, StoreError, authority};

pub(crate) use event::{
    encode_stage,
    sharing::{sharing_digest, validate_sharing_events},
};
pub(crate) use retention::validate_log;
pub(crate) use signal::Signal;

/// The activation transaction imports pre-watch events without timestamps.
/// Subsequent writes touch only new rows in the partial index. If the host
/// clock is temporarily unavailable, defer aging until it recovers.
pub(crate) fn stamp(db: &Connection, now: u64) -> crate::Result<()> {
    if let Ok(now) = i64::try_from(now)
        && now > 0
    {
        db.execute(
            "UPDATE events SET recorded_at=?1 WHERE recorded_at=0",
            [now],
        )?;
    }
    Ok(())
}

fn time(now: u64) -> crate::Result<u64> {
    if now == 0 {
        return Err(StoreError::Configuration);
    }
    i64::try_from(now)?;
    Ok(now)
}

impl WatchStore for SqliteStore {
    fn watch_capacity(&self) -> &Capacity {
        self.watch.capacity()
    }

    fn check_grant(&self, scope: Scope) -> Result<(), StoreFailure> {
        self.read(|db| authority::check(db, scope))
            .map_err(Into::into)
    }

    fn current(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<(Task, Projection)>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            read::current(db, scope, task)
        })
        .map_err(Into::into)
    }

    fn snapshot(&self, scope: Scope, filter: Filter) -> Result<SnapshotRows, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            let (rows, excluded) =
                read::snapshot(db, scope, filter, time(self.clock.now())?, SNAPSHOT_ROWS)?;
            if excluded.is_some() {
                return Err(StoreError::QuotaExceeded);
            }
            Ok(rows)
        })
        .map_err(Into::into)
    }

    fn partition(
        &self,
        scope: Scope,
        range: TaskRange,
    ) -> Result<(SnapshotRows, Option<TaskId>), StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            let filter = Filter::Range(range);
            read::snapshot(db, scope, filter, time(self.clock.now())?, PAGE_ROWS)
        })
        .map_err(Into::into)
    }

    fn validate_cursor(&self, scope: Scope, scanned: u64) -> Result<u64, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            read::validate(db, scanned)?;
            time(self.clock.now())
        })
        .map_err(Into::into)
    }

    fn scan(
        &self,
        scope: Scope,
        filter: Filter,
        after: u64,
        limit: NonZeroU16,
    ) -> Result<Scan, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            read::scan(db, scope, filter, after, limit)
        })
        .map_err(Into::into)
    }

    fn visible_statuses(
        &self,
        scope: Scope,
        filter: Filter,
        scanned: u64,
        keys: &[StatusKey],
    ) -> Result<Vec<VisibleStatus>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            let bounds = read::validate(db, scanned)?;
            status::visible_statuses(db, scope, filter, keys, bounds)
        })
        .map_err(Into::into)
    }

    fn register(&self) -> Result<u64, StoreFailure> {
        self.watch.register().map_err(Into::into)
    }

    fn wait(&self, registered: u64, timeout: Duration) -> Result<(), StoreFailure> {
        self.watch
            .wait(registered, timeout.min(Duration::from_secs(1)))
            .map_err(Into::into)
    }

    fn wake(&self) {
        self.watch.notify();
    }

    fn prune(&self, history: History, retention: Retention) -> Result<Pruned, StoreFailure> {
        let clock = self.clock.clone();
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                retention::prune(db, retention, time(clock.now())?)
            })
            .map_err(Into::into)
    }
}
