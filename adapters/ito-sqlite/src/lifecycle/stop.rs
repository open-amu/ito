//! Preserve the original stop obligation across lost acknowledgements.
//! Only complete child evidence can retire the verified parent lifetime.

use ito_domain::Binding;
use rusqlite::{Connection, OptionalExtension, params};

use super::required;
use crate::{Result, StoreError};

pub(super) fn dispatch(db: &Connection, binding: Binding) -> Result<i64> {
    let execution = binding.attempt.execution.id.get();
    let attempt = db.query_row(
        "INSERT INTO attempts (execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal)
         SELECT x.execution_id, 1 + (SELECT max(attempt) FROM attempts WHERE execution_id=?1),
                o.effect_id,x.generation,x.instance_id,x.instance_epoch,coalesce(a.ordinal,0)+1
         FROM outbox o JOIN executions x USING(execution_id)
         LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
         WHERE o.execution_id=?1 AND o.binding_id=?2 AND o.kind='stop' AND o.state='ready'
         RETURNING attempt",
        [execution, binding.id.get()],
        |row| row.get(0),
    ).optional()?.ok_or(StoreError::Corrupt)?;
    required(db.execute(
        "UPDATE outbox SET state='dispatching',last_attempt=?1
         WHERE execution_id=?2 AND binding_id=?3 AND kind='stop' AND state='ready'",
        params![attempt, execution, binding.id.get()],
    )?)?;
    Ok(attempt)
}

pub(super) fn uncertain(db: &Connection, binding: Binding, attempt: i64) -> Result<()> {
    let execution = binding.attempt.execution.id.get();
    required(db.execute(
        "UPDATE attempts SET was_uncertain=1 WHERE execution_id=?1 AND attempt=?2 AND was_uncertain=0",
        params![execution, attempt],
    )?)?;
    required(db.execute(
        "UPDATE outbox SET state='uncertain'
         WHERE execution_id=?1 AND binding_id=?2 AND kind='stop'
           AND state='dispatching' AND last_attempt=?3",
        params![execution, binding.id.get(), attempt],
    )?)
}

pub(super) fn resolve(db: &Connection, binding: Binding, attempt: i64, sent: bool) -> Result<()> {
    let (state, result) = if sent {
        ("confirmed", Some("applied"))
    } else {
        ("ready", None)
    };
    required(db.execute(
        "UPDATE outbox SET state=?1,result=?2
         WHERE execution_id=?3 AND binding_id=?4 AND kind='stop'
           AND state IN ('dispatching','uncertain') AND last_attempt=?5",
        params![
            state,
            result,
            binding.attempt.execution.id.get(),
            binding.id.get(),
            attempt
        ],
    )?)
}

/// Recover only effects sent by this control path. Previously accepted stops
/// still await closure, with their child inventory and progress intact.
pub(crate) fn recover(db: &Connection) -> Result<()> {
    let stops = db.query_row(
        "SELECT count(*) FROM control_actions WHERE kind='stop' AND state='dispatching'",
        [],
        |r| r.get::<_, usize>(0),
    )?;
    let attempts = db.execute(
        "UPDATE attempts SET was_uncertain=1
         WHERE (execution_id,attempt) IN (
             SELECT execution_id,stop_attempt FROM control_actions
             WHERE kind='stop' AND state='dispatching') AND was_uncertain=0",
        [],
    )?;
    let effects = db.execute(
        "UPDATE outbox SET state='uncertain'
         WHERE kind='stop' AND state='dispatching' AND (execution_id,binding_id,last_attempt) IN (
             SELECT execution_id,binding_id,stop_attempt FROM control_actions
             WHERE kind='stop' AND state='dispatching')",
        [],
    )?;
    db.execute(
        "UPDATE control_actions SET state='uncertain' WHERE state='dispatching'",
        [],
    )?;
    if stops != attempts
        || stops != effects
        || db
            .prepare("SELECT 1 FROM control_actions WHERE state='dispatching'")?
            .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
