//! Bound work by examined rows before filtering. Every page is a short read transaction.

use std::num::{NonZeroU16, NonZeroU64};

use ito_domain::TaskId;
use ito_ports::{
    acceptance::Scope,
    watch::{Filter, Projection, SCAN_ROWS, SNAPSHOT_ROWS, Scan, SnapshotRows},
};
use rusqlite::{Connection, params};

use super::event;
use crate::{Result, StoreError, projection};

pub(super) fn bounds(db: &Connection) -> Result<(u64, u64)> {
    Ok(db.query_row(
        "SELECT retained_after,high_water FROM event_cursor WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub(super) fn validate(db: &Connection, scanned: u64) -> Result<u64> {
    let (retained_after, high_water) = bounds(db)?;
    if scanned < retained_after || scanned > high_water {
        return Err(StoreError::CursorExpired);
    }
    Ok(high_water)
}

pub(super) fn snapshot(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    issued_at: u64,
) -> Result<SnapshotRows> {
    let (retained_after, high_water) = bounds(db)?;
    let (first, last) = match filter {
        Filter::All => (1, i64::MAX),
        Filter::Task(task) => (i64::try_from(task.get())?, i64::try_from(task.get())?),
    };
    let mut query = db.prepare_cached(
        "SELECT t.task_id AS owner,t.updated_seq,e.* FROM operations o JOIN tasks t USING(task_id)
         LEFT JOIN events e ON e.seq=t.updated_seq AND e.task_id=t.task_id AND e.revision=t.revision
             AND e.control_version=t.control_version AND e.desired=t.desired AND e.released=t.released
         WHERE o.principal_id=?1 AND o.kind='create' AND o.task_id BETWEEN ?2 AND ?3
         ORDER BY o.task_id LIMIT ?4 + 1",
    )?;
    let mut results = query.query(params![scope.principal.get(), first, last, SNAPSHOT_ROWS])?;
    let mut rows = Vec::new();
    while let Some(row) = results.next()? {
        if rows.len() == usize::from(SNAPSHOT_ROWS) {
            return Err(StoreError::QuotaExceeded);
        }
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let sequence = NonZeroU64::new(row.get(1)?).ok_or(StoreError::Corrupt)?;
        if sequence.get() > high_water {
            return Err(StoreError::Corrupt);
        }
        // The matching head event already carries these exact public facts.
        // Only a pruned head requires rebuilding the private writer history.
        let head = if sequence.get() > retained_after {
            event::decode(row)?
        } else {
            let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
            Projection::from_task(&task, sequence)
        };
        rows.push(head);
    }
    Ok(SnapshotRows {
        rows,
        high_water,
        issued_at,
    })
}

pub(super) fn scan(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    after: u64,
    limit: NonZeroU16,
) -> Result<Scan> {
    let high_water = validate(db, after)?;
    let limit = limit.get().min(SCAN_ROWS);
    let mut query = db.prepare_cached(
        "SELECT e.*,EXISTS(
             SELECT 1 FROM operations o WHERE o.task_id=e.task_id AND o.kind='create'
             AND o.principal_id=?1
         ) AS visible FROM events e WHERE seq>?2 ORDER BY seq LIMIT ?3",
    )?;
    let mut rows = query.query(params![scope.principal.get(), after, limit])?;
    let mut scanned = after;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        let sequence = row.get::<_, u64>("seq")?;
        if scanned.checked_add(1) != Some(sequence) || sequence > high_water {
            return Err(StoreError::Corrupt);
        }
        scanned = sequence;
        if row.get::<_, bool>("visible")? {
            let change = event::decode(row)?;
            if filter.includes(change.task) {
                changes.push(change);
            }
        }
    }
    if scanned != high_water && scanned - after < u64::from(limit) {
        return Err(StoreError::Corrupt);
    }
    Ok(Scan { scanned, changes })
}
