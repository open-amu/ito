//! Restart owns the profile lock. No delivery from a previous host can be
//! treated as unsent, including one interrupted before calling the driver.

mod survey;

use ito_domain::{CreateAttempt, Creation, TaskId};
use ito_ports::store::CommitPlan;
use rusqlite::{Connection, OptionalExtension};

use crate::{Result, StoreError, commit, lifecycle, projection};

pub(crate) fn can_dispatch(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT verified FROM recovery_barrier JOIN store_meta USING(store_epoch)
         WHERE recovery_barrier.singleton=1",
        [],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(StoreError::Corrupt)
}

pub(crate) fn restart(db: &Connection) -> Result<()> {
    can_dispatch(db)?;
    projection::recover_inventory(db)?;
    lifecycle::recover(db)?;
    let mut pending = db.prepare(
        "SELECT x.task_id, o.effect_id FROM outbox o JOIN executions x USING(execution_id)
         WHERE o.kind='create' AND o.state='dispatching' AND o.effect_id>?1
         ORDER BY o.effect_id LIMIT 1",
    )?;
    let mut cursor = 0_u64;
    while let Some((raw, effect)) = pending
        .query_row([cursor], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?
    {
        let id = TaskId::new(raw).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, id)?.ok_or(StoreError::Corrupt)?;
        let Creation::Dispatching(number) = task.creation() else {
            return Err(StoreError::Corrupt);
        };
        let attempt = CreateAttempt {
            execution: task.execution(),
            number,
        };
        let plan = CommitPlan::uncertain(&task, attempt).map_err(|_| StoreError::Corrupt)?;
        commit::transition(db, &plan, None)?;
        cursor = effect;
    }
    Ok(())
}
