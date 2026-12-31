//! Keep a prior grant's full scan barrier after non-execution. Only
//! the current grant may supply intent or complete the current check.

use super::{decode, valid};
use crate::{Result, StoreError};
use ito_domain::{Attempt, ControlVersion, Desired, Recheck, Task};
use rusqlite::{Connection, Row};

pub(super) fn dispatch(db: &Connection, mut task: Task) -> Result<(Task, Option<Attempt>)> {
    let mut query = db.prepare_cached(
        "SELECT attempt, check_intent FROM attempts
         WHERE execution_id=?1 AND check_intent IS NOT NULL ORDER BY attempt DESC LIMIT 1",
    )?;
    let mut rows = query.query([task.execution().id.get()])?;
    let Some(row) = rows.next()? else {
        return Ok((task, None));
    };
    let attempt = decode(row.get(0)?, Attempt::new)?;
    let intent = match row.get::<_, String>(1)?.as_str() {
        "run" => Desired::Run,
        "paused" => Desired::Paused,
        _ => return Err(StoreError::Corrupt),
    };
    if Some(attempt) == task.last_attempt() && intent != task.desired() {
        if intent != Desired::Paused {
            return Err(StoreError::Corrupt);
        }
        task = valid(task.rebuild_paused_dispatch())?;
    }
    Ok((task, Some(attempt)))
}

pub(super) fn rebuild(
    db: &Connection,
    row: &Row<'_>,
    task: Task,
    check_attempt: Option<Attempt>,
    dispatched: ControlVersion,
) -> Result<Task> {
    let recheck = match row.get::<_, String>("recheck")?.as_str() {
        "idle" => Recheck::Idle,
        "retiring" => Recheck::Retiring,
        "queued" => Recheck::Queued,
        "scanning" => Recheck::Scanning,
        _ => return Err(StoreError::Corrupt),
    };
    // A prior paused check can still own this binding when a newer
    // request arrives. Its late seal may never settle the new request.
    let scanning = check_attempt.is_some()
        && check_attempt == task.last_attempt()
        && dispatched == task.control_version()
        && task.checkpoint_serial().is_none();
    if (recheck == Recheck::Scanning) != scanning {
        return Err(StoreError::Corrupt);
    }
    if recheck != Recheck::Idle
        && !db
            .prepare_cached(
                "SELECT 1 FROM recheck_requests
         WHERE task_id=?1 AND control_version=?2 AND finished_seq IS NULL",
            )?
            .exists([task.execution().task.get(), task.control_version().get()])?
    {
        return Err(StoreError::Corrupt);
    }
    valid(task.rebuild_recheck(recheck, check_attempt, row.get("check_changes")?))
}
