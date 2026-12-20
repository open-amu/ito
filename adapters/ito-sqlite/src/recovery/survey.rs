//! Verify the complete external inventory against the same history and
//! watermark as the request. A single unaccounted writer keeps every hold.

use std::collections::HashSet;

use ito_domain::{Session, TaskId};
use ito_ports::{
    delivery::RecoveryStore,
    driver::{LiveWriter, ProfileInventory},
    service::History,
    store::{CommitPlan, StoreFailure},
};
use rusqlite::{Connection, params};

use super::can_dispatch;
use crate::{Result, SqliteStore, StoreError, authority, commit, projection};

impl RecoveryStore for SqliteStore {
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
            .transact(move |db| {
                authority::check_history(db, history)?;
                if survey.history != history {
                    return Err(StoreError::WrongEpoch);
                }
                if can_dispatch(db)? || watermark(db)? != expected {
                    return Err(StoreError::StalePlan);
                }
                if !complete(db, &survey)? {
                    return Ok(false);
                }
                clear_holds(db)?;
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

fn session_key(session: Session) -> (u64, u64) {
    (session.instance.get(), session.epoch.get())
}

fn complete(db: &Connection, survey: &ProfileInventory) -> Result<bool> {
    // A late writer after release has a durable stop. An empty survey
    // alone must not erase the obligation to prove all children drained.
    if db
        .prepare_cached(
            "SELECT 1 FROM tasks JOIN executions USING(task_id) JOIN bindings USING(execution_id)
         WHERE tasks.released=1 AND bindings.active=1",
        )?
        .exists([])?
    {
        return Ok(false);
    }
    let sessions: HashSet<_> = survey.sessions.iter().copied().map(session_key).collect();
    let mut original = db.prepare(
        "SELECT DISTINCT instance_id,instance_epoch FROM executions JOIN tasks USING(task_id)
         WHERE frozen_after_restore=1 OR (released=1 AND EXISTS (
             SELECT 1 FROM quarantines q WHERE q.execution_id=executions.execution_id))",
    )?;
    let mut rows = original.query([])?;
    while let Some(row) = rows.next()? {
        if !sessions.contains(&(row.get(0)?, row.get(1)?)) {
            return Ok(false);
        }
    }
    let mut seen = HashSet::new();
    for writer in &survey.writers {
        if !sessions.contains(&session_key(writer.binding.attempt.execution.session))
            || !seen.insert(writer.binding.id)
            || !known_writer(db, *writer)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

// A writer created after the snapshot must be resolved independently.
// Matching just a task, output, native ID or session cannot establish ownership.
fn known_writer(db: &Connection, writer: LiveWriter) -> Result<bool> {
    let attempt = writer.binding.attempt;
    let owner = attempt.execution;
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM bindings b JOIN executions x USING(execution_id)
         JOIN claims c USING(execution_id,task_id)
         WHERE b.active=1 AND x.active=1 AND b.binding_id=?1 AND b.attempt=?2
           AND x.task_id=?3 AND x.execution_id=?4 AND x.generation=?5
           AND x.instance_id=?6 AND x.instance_epoch=?7 AND c.output_id=?8",
        )?
        .exists(params![
            writer.binding.id.get(),
            attempt.number.get(),
            owner.task.get(),
            owner.id.get(),
            owner.generation.get(),
            owner.session.instance.get(),
            owner.session.epoch.get(),
            writer.output.get()
        ])?)
}

fn clear_holds(db: &Connection) -> Result<()> {
    let mut held =
        db.prepare("SELECT task_id FROM tasks WHERE frozen_after_restore=1 ORDER BY task_id")?;
    // Do not mutate the result set while stepping the statement.
    let ids = held
        .query_map([], |r| r.get::<_, u64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for raw in ids {
        let id = TaskId::new(raw).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, id)?.ok_or(StoreError::Corrupt)?;
        let plan = CommitPlan::restore_verified(&task).map_err(|_| StoreError::Corrupt)?;
        commit::observe(db, &plan)?;
    }
    Ok(())
}
