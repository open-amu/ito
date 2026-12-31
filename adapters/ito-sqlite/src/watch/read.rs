//! A snapshot captures its rows, optional range boundary and high water in one transaction.

use std::num::{NonZeroU16, NonZeroU64};

use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::Scope,
    watch::{Filter, Projection, SCAN_ROWS, Scan, SnapshotRows},
};
use rusqlite::{Connection, Row, params};

use super::event;
use crate::{Result, StoreError, projection};

pub(super) fn bounds(db: &Connection) -> Result<(u64, u64)> {
    Ok(db.query_row(
        "SELECT retained_after,high_water FROM event_cursor WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub(super) fn validate(db: &Connection, scanned: u64) -> Result<(u64, u64)> {
    let (retained_after, high_water) = bounds(db)?;
    if scanned < retained_after || scanned > high_water {
        return Err(StoreError::CursorExpired);
    }
    Ok((retained_after, high_water))
}

// Selection versions restart with the execution. Resolve the refusal
// by its unique sequence, then check the owner even for a pruned head.
pub(super) const HEADS: &str =
    "SELECT t.task_id AS owner,t.updated_seq,e.*,
            r.selection_version AS declined,r.reason AS refusal FROM operations o JOIN tasks t USING(task_id)
     LEFT JOIN watch_events e ON e.seq=t.updated_seq AND e.task_id=t.task_id AND e.revision=t.revision
         AND e.control_version=t.control_version AND e.desired=t.desired AND e.released=t.released
     LEFT JOIN selection_rejections r ON r.event_seq=t.updated_seq
        AND EXISTS (SELECT 1 FROM executions x
                    WHERE x.execution_id=r.execution_id AND x.task_id=t.task_id)
     WHERE o.principal_id=?1 AND o.kind='create'";

fn range(db: &Connection) -> rusqlite::Result<rusqlite::CachedStatement<'_>> {
    db.prepare_cached(&format!(
        "{HEADS} AND o.task_id BETWEEN ?2 AND ?3 ORDER BY o.task_id LIMIT ?4 + 1"
    ))
}

fn sequence(row: &Row<'_>, high_water: u64) -> Result<NonZeroU64> {
    NonZeroU64::new(row.get("updated_seq")?)
        .filter(|value| value.get() <= high_water)
        .ok_or(StoreError::Corrupt)
}

fn rebuild(
    db: &Connection,
    row: &Row<'_>,
    task_id: TaskId,
    sequence: NonZeroU64,
) -> Result<(Task, Projection)> {
    let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
    let mut record = Projection::from_task(&task, sequence);
    record.selection_rejection = event::rejection(row)?;
    Ok((task, record))
}

// The matching head event already carries these exact public facts.
// Only a pruned head requires rebuilding the private writer history.
pub(super) fn head(
    db: &Connection,
    row: &Row<'_>,
    task_id: TaskId,
    (retained_after, high_water): (u64, u64),
) -> Result<Projection> {
    let sequence = sequence(row, high_water)?;
    if sequence.get() > retained_after {
        event::decode(row)
    } else {
        Ok(rebuild(db, row, task_id, sequence)?.1)
    }
}

pub(super) fn current(
    db: &Connection,
    scope: Scope,
    task: TaskId,
) -> Result<Option<(Task, Projection)>> {
    let (retained_after, high_water) = bounds(db)?;
    let mut query = range(db)?;
    let mut results = query.query(params![scope.principal.get(), task.get(), task.get(), 1])?;
    let Some(row) = results.next()? else {
        return Ok(None);
    };
    let sequence = sequence(row, high_water)?;
    let (task, record) = rebuild(db, row, task, sequence)?;
    if sequence.get() > retained_after && event::decode(row)? != record {
        return Err(StoreError::Corrupt);
    }
    if results.next()?.is_some() {
        return Err(StoreError::Corrupt);
    }
    Ok(Some((task, record)))
}

pub(super) fn snapshot(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    issued_at: u64,
    limit: u16,
) -> Result<(SnapshotRows, Option<TaskId>)> {
    let (retained_after, high_water) = bounds(db)?;
    let (first, last) = match filter {
        Filter::All => (1, i64::MAX),
        Filter::Task(task) => (i64::try_from(task.get())?, i64::try_from(task.get())?),
        Filter::Range(range) => {
            let first = i64::try_from(range.start().get())?;
            let last = match range.end() {
                Some(next) => i64::try_from(next.get())?
                    .checked_sub(1)
                    .ok_or(StoreError::OutOfRange)?,
                None => i64::MAX,
            };
            (first, last)
        }
    };
    let mut query = range(db)?;
    let mut results = query.query(params![scope.principal.get(), first, last, limit])?;
    let mut rows = Vec::new();
    let mut excluded = None;
    while let Some(row) = results.next()? {
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        // Split at a visible ID, never at a guessed successor. Allocations
        // can commit out of order and restored histories have large gaps.
        if rows.len() == usize::from(limit) {
            excluded = Some(task_id);
            break;
        }
        // A version watermark makes the byte ceiling fall between powers
        // of two. Do not double the last allocation beyond that ceiling.
        let maximum = usize::from(limit);
        if rows.len() == rows.capacity() && rows.len() > maximum / 2 {
            rows.reserve_exact(maximum - rows.len());
        }
        rows.push(head(db, row, task_id, (retained_after, high_water))?);
    }
    let snapshot = SnapshotRows {
        rows,
        high_water,
        issued_at,
    };
    Ok((snapshot, excluded))
}

pub(super) fn scan(
    db: &Connection,
    scope: Scope,
    filter: Filter,
    after: u64,
    limit: NonZeroU16,
) -> Result<Scan> {
    let (_, high_water) = validate(db, after)?;
    let limit = limit.get().min(SCAN_ROWS);
    // Retired generations still own their earlier events.
    let mut query = db.prepare_cached(
        "SELECT e.*,r.selection_version AS declined,r.reason AS refusal,EXISTS(
             SELECT 1 FROM operations o WHERE o.task_id=e.task_id AND o.kind='create'
             AND o.principal_id=?1
         ) AS visible FROM watch_events e
         LEFT JOIN selection_rejections r ON r.event_seq=e.seq
            AND EXISTS (SELECT 1 FROM executions x
                        WHERE x.execution_id=r.execution_id AND x.task_id=e.task_id)
         WHERE seq>?2 ORDER BY seq LIMIT ?3",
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
