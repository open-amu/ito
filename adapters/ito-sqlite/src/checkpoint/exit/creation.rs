//! The writer may have existed without a binding. Only a quiescent
//! inventory for that exact attempt can be retired with the execution.

use super::super::{Group, origin, restart};
use crate::{Result, StoreError, files};
use ito_domain::{CheckpointSerial, CreateAttempt, SelectionStatus, Session, Task};
use ito_ports::store::History;
use rusqlite::{Connection, params};

pub(super) fn check(db: &Connection, task: &Task, attempt: CreateAttempt) -> Result<()> {
    if !db
        .prepare_cached(
            "SELECT 1 FROM inventories i JOIN outbox o USING(execution_id)
         WHERE i.execution_id=?1 AND i.attempt=?2 AND o.kind='create'
           AND o.state='uncertain' AND o.last_attempt=i.attempt
           AND i.claimed=0 AND i.revision<=?3
           AND (i.status='suspended' OR (i.status='pending' AND i.revision=?3))",
        )?
        .exists([
            attempt.execution.id.get(),
            attempt.number.get(),
            task.revision().get(),
        ])?
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

pub(super) fn source(db: &Connection, task: &Task) -> Result<(Group, CheckpointSerial)> {
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        return Err(StoreError::StalePlan);
    };
    let (source, serial) = origin::read(db, task, key.manifest_id)?;
    task.check_create_exit_source(source.binding, source.choice.key())
        .map_err(|_| StoreError::StalePlan)?;
    files::check_held(db, task.execution().id, &source.base)?;
    restart::check_payloads(db, task.execution().id)?;
    Ok((source, serial))
}

pub(super) fn record(
    db: &Connection,
    history: History,
    attempt: CreateAttempt,
    successor: Session,
    purpose: &str,
) -> Result<()> {
    let execution = attempt.execution.id.get();
    let number = attempt.number.get();
    if db.execute(
        "INSERT INTO create_exits(execution_id,attempt,issued_epoch,successor_epoch,purpose)
         VALUES(?1,?2,?3,?4,?5)",
        params![
            execution,
            number,
            history.epoch.get(),
            successor.epoch.get(),
            purpose
        ],
    )? != 1
        || db.execute(
            "UPDATE inventories SET status='cancelled'
         WHERE execution_id=?1 AND attempt=?2 AND claimed=0 AND status IN ('pending','suspended')",
            [execution, number],
        )? != 1
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}
