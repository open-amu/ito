//! Listing and leasing share one eligibility rule. Scheduling time only
//! permits a read-only lookup. It can never prove non-execution.

use ito_domain::{Attempt, CreateAttempt, Execution};
use rusqlite::{Connection, OptionalExtension};

use super::number;
use crate::{Result, StoreError};

const RETRY_SECONDS: i64 = 5;
const RECHECK_SECONDS: i64 = 60;

// Incomplete lookups remain pending. Completed checks with no new facts
// stay asleep unless this is the unresolved creation itself. A clock
// rollback permits a fresh lookup rather than delaying shutdown forever.
// Older stores had no cooldown and can recheck unresolved calls immediately.
const DUE: &str = "
    SELECT i.attempt,t.revision
      FROM inventories i JOIN executions x USING(execution_id)
      JOIN tasks t USING(task_id) JOIN outbox o ON o.execution_id=i.execution_id
     WHERE i.execution_id=?1 AND i.attempt BETWEEN ?2 AND ?3 AND i.claimed=0
       AND x.active=1 AND x.task_id=?4 AND x.generation=?5
       AND x.instance_id=?6 AND x.instance_epoch=?7 AND o.kind='create'
       AND (o.state<>'dispatching' OR i.attempt<>o.last_attempt)
       AND ((i.status='pending' AND i.revision=t.revision)
            OR (i.status='suspended' AND o.state='uncertain' AND i.attempt=o.last_attempt))
       AND (i.deferred_at=0 OR (?8>0 AND (?8<i.deferred_at OR
            ?8-i.deferred_at >= CASE i.status WHEN 'pending' THEN ?9 ELSE ?10 END)))
     ORDER BY i.attempt";

fn filters(owner: Execution, first: i64, last: i64, now: u64) -> Result<[i64; 10]> {
    Ok([
        number(owner.id.get())?,
        first,
        last,
        number(owner.task.get())?,
        number(owner.generation.get())?,
        number(owner.session.instance.get())?,
        number(owner.session.epoch.get())?,
        number(now)?,
        RETRY_SECONDS,
        RECHECK_SECONDS,
    ])
}

pub(crate) fn pending_inventory(
    db: &Connection,
    execution: Execution,
    now: u64,
) -> Result<Vec<CreateAttempt>> {
    let mut query = db.prepare_cached(DUE)?;
    let mut rows = query.query(filters(execution, 1, i64::MAX, now)?)?;
    let mut work = Vec::new();
    while let Some(row) = rows.next()? {
        let number = Attempt::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        work.push(CreateAttempt { execution, number });
    }
    Ok(work)
}

pub(super) fn due_revision(
    db: &Connection,
    attempt: CreateAttempt,
    now: u64,
) -> Result<Option<i64>> {
    let n = number(attempt.number.get())?;
    Ok(db
        .prepare_cached(DUE)?
        .query_row(filters(attempt.execution, n, n, now)?, |row| row.get(1))
        .optional()?)
}
