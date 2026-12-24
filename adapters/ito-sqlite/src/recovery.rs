//! Restart owns the profile lock. No delivery from a previous host can be
//! treated as unsent, including one interrupted before calling the driver.

mod survey;
#[cfg(test)]
pub(crate) mod tests;

use ito_domain::{CreateAttempt, Creation, TaskId};
use ito_ports::{
    recovery::{ProfileInventory, RecoveryStore},
    store::{CommitPlan, History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, SqliteStore, StoreError, authority, commit, control, network, projection};

// SQLite maps every nonzero integer to true. Reject damaged barrier flags
// before converting the row to a permission for dispatch or network changes.
pub(crate) fn can_dispatch(db: &Connection) -> Result<bool> {
    crate::reader::guard_row(
        db,
        "SELECT verified FROM recovery_barrier JOIN store_meta USING(store_epoch)
         WHERE recovery_barrier.singleton=1 AND verified IN (0,1)",
        |row| row.get(0),
    )
    .optional()?
    .ok_or(StoreError::Corrupt)
}

pub(crate) fn restart(db: &Connection) -> Result<()> {
    can_dispatch(db)?;
    projection::recover_inventory(db)?;
    control::recover(db)?;
    network::restart(db)?;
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

impl RecoveryStore for SqliteStore {
    fn release_claim(
        &self,
        history: History,
        plan: CommitPlan,
    ) -> std::result::Result<bool, StoreFailure> {
        self.writer
            .submit(true, move |db| {
                authority::check_history(db, history)?;
                commit::release(db, &plan)
            })
            .map_err(Into::into)
    }

    fn recovery_page(
        &self,
        history: History,
        after: Option<TaskId>,
        limit: std::num::NonZeroU16,
    ) -> std::result::Result<Vec<TaskId>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let mut query = db.prepare_cached(
                "SELECT t.task_id FROM tasks t WHERE t.task_id>?1 AND (t.released=0 OR EXISTS (
                    SELECT 1 FROM executions x JOIN bindings b USING(execution_id)
                    WHERE x.task_id=t.task_id AND b.active=1))
                 ORDER BY t.task_id LIMIT ?2",
            )?;
            let mut rows = query.query(params![after.map_or(0, TaskId::get), limit.get()])?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                ids.push(TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?);
            }
            Ok(ids)
        })
        .map_err(Into::into)
    }

    fn recovery_watermark(
        &self,
        history: History,
    ) -> std::result::Result<Option<u64>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            if can_dispatch(db)? {
                return Ok(None);
            }
            Ok(Some(watermark(db)?))
        })
        .map_err(Into::into)
    }

    fn verify_inventory(
        &self,
        history: History,
        expected: u64,
        survey: ProfileInventory,
    ) -> std::result::Result<bool, StoreFailure> {
        self.writer
            .submit(true, move |db| {
                authority::check_history(db, history)?;
                if survey.history != history {
                    return Err(StoreError::WrongEpoch);
                }
                if can_dispatch(db)? {
                    return Ok(true);
                }
                if watermark(db)? != expected {
                    return Err(StoreError::StalePlan);
                }
                if !survey::complete(db, &survey)? {
                    return Ok(false);
                }
                survey::clear_holds(db, &survey)?;
                if db.execute(
                    "UPDATE recovery_barrier SET verified=1 WHERE store_epoch=?1 AND verified=0",
                    [history.epoch.get()],
                )? != 1
                {
                    return Err(StoreError::Corrupt);
                }
                Ok(true)
            })
            .map_err(Into::into)
    }
}

fn watermark(db: &Connection) -> Result<u64> {
    Ok(db.query_row(
        "SELECT high_water FROM event_cursor WHERE singleton=1",
        [],
        |r| r.get(0),
    )?)
}
