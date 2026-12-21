//! Preserve the original stop obligation across lost acknowledgements.
//! Only a complete child inventory can retire the verified parent lifetime.

use ito_domain::{Binding, Task};
use ito_ports::control::Action;
use rusqlite::{Connection, OptionalExtension, params};

use super::{action, required};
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

// The stop attempt already owns the outbox entry in this transaction.
// A failed insertion of the new control rolls both changes back together.
pub(super) fn interrupt_selection(db: &Connection, previous: Action) -> Result<()> {
    action::lookup(db, previous)?
        .filter(|row| !row.superseded && row.state == "uncertain")
        .ok_or(StoreError::StalePlan)?
        .set_state(db, previous, "interrupted", None)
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

/// At release, recheck every lifetime and its sealed manifest under the
/// same writer transaction that will remove the synthetic claim.
pub(crate) fn drained(db: &Connection, task: &Task) -> Result<bool> {
    let count = task.writers().len();
    let valid = db.query_row(
        "SELECT count(*)=?2 AND count(*)=count(a.control_id)
             AND NOT EXISTS (SELECT 1 FROM control_actions WHERE execution_id=?1 AND superseded_epoch IS NULL
                             AND state IN ('dispatching','uncertain','stopping'))
         FROM bindings b LEFT JOIN outbox o ON b.execution_id=o.execution_id
             AND b.binding_id=o.binding_id AND b.active=0 AND o.kind='stop'
             AND o.state='confirmed' AND o.result='applied'
         LEFT JOIN control_actions a ON o.execution_id=a.execution_id
             AND o.binding_id=a.binding_id AND o.last_attempt=a.stop_attempt AND a.state='drained'
             AND a.child_count=(SELECT count(*) FROM control_children WHERE control_id=a.control_id)
             AND NOT EXISTS (SELECT 1 FROM control_children WHERE control_id=a.control_id
                             AND (slot>=a.child_count OR stopped=0 OR closed=0 OR detached=0))
         WHERE b.execution_id=?1",
        params![task.execution().id.get(), count],
        |row| row.get(0),
    )?;
    Ok(valid)
}
