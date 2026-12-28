//! Verify the complete external inventory against the same history and
//! watermark as the request. A single unaccounted writer keeps every hold.

use std::collections::{HashMap, HashSet};

use ito_domain::{Binding, Session, TaskId};
use ito_ports::recovery::{LiveWriter, PayloadCustody, ProfileInventory};
use rusqlite::{Connection, params};

use crate::{Result, StoreError, commit, projection};

fn session_key(session: Session) -> (u64, u64) {
    (session.instance.get(), session.epoch.get())
}

pub(super) fn complete(db: &Connection, survey: &ProfileInventory) -> Result<bool> {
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
    // Only a committed handoff accounts for an inactive predecessor.
    // Check each execution before deduplicating sessions. Any writer
    // still reported for that predecessor fails the live checks below.
    let mut original = db.prepare(
        "SELECT DISTINCT x.instance_id,x.instance_epoch
         FROM executions x JOIN tasks t USING(task_id)
         LEFT JOIN execution_handoffs r ON r.origin=x.execution_id
         WHERE (t.frozen_after_restore=1 AND (x.active=1 OR r.origin IS NULL))
            OR (t.released=1 AND EXISTS (
                SELECT 1 FROM quarantines q WHERE q.execution_id=x.execution_id))",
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
    // Every active binding inherited from the snapshot needs a phase
    // observation. Omission alone proves neither running nor drained.
    let mut active = db.prepare_cached(
        "SELECT b.binding_id FROM bindings b JOIN executions x USING(execution_id)
         JOIN tasks t USING(task_id) WHERE b.active=1 AND t.frozen_after_restore=1",
    )?;
    let mut rows = active.query([])?;
    while let Some(row) = rows.next()? {
        let id = ito_domain::BindingId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        if !seen.contains(&id) {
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
    // The backup may predate the first selection. An inherited binding
    // must relinquish later payload grants even when no head is on disk.
    let detached = match writer.payloads {
        PayloadCustody::Detached => true,
        PayloadCustody::Retained => false,
    };
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM bindings b JOIN executions x USING(execution_id)
         JOIN claims c USING(execution_id,task_id) JOIN tasks t USING(task_id)
         WHERE b.active=1 AND x.active=1 AND b.binding_id=?1 AND b.attempt=?2
           AND x.task_id=?3 AND x.execution_id=?4 AND x.generation=?5
           AND x.instance_id=?6 AND x.instance_epoch=?7 AND c.output_id=?8
           AND (t.frozen_after_restore=0 OR ?9)",
        )?
        .exists(params![
            writer.binding.id.get(),
            attempt.number.get(),
            owner.task.get(),
            owner.id.get(),
            owner.generation.get(),
            owner.session.instance.get(),
            owner.session.epoch.get(),
            writer.output.get(),
            detached
        ])?)
}

fn supersede_controls(db: &Connection, survey: &ProfileInventory) -> Result<()> {
    // The old host is fenced and the survey attests that earlier calls
    // have settled. Old inspections cannot supersede this newer phase.
    db.execute(
        "UPDATE control_actions SET superseded_epoch=?1
         WHERE issued_epoch<?1 AND superseded_epoch IS NULL AND kind IN ('pause','resume','select')
           AND state='uncertain' AND execution_id IN (
               SELECT execution_id FROM executions JOIN tasks USING(task_id)
               WHERE frozen_after_restore=1)",
        [survey.history.epoch.get()],
    )?;
    if db
        .prepare_cached(
            "SELECT 1 FROM control_actions a JOIN executions x USING(execution_id)
         JOIN tasks t USING(task_id) WHERE t.frozen_after_restore=1
           AND a.kind IN ('pause','resume','select') AND a.superseded_epoch IS NULL
           AND a.state IN ('dispatching','uncertain')",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn clear_holds(db: &Connection, survey: &ProfileInventory) -> Result<()> {
    supersede_controls(db, survey)?;
    let mut paused = HashMap::<TaskId, Vec<Binding>>::new();
    for writer in survey.writers.iter().filter(|writer| writer.paused) {
        paused
            .entry(writer.binding.attempt.execution.task)
            .or_default()
            .push(writer.binding);
    }
    let mut held =
        db.prepare("SELECT task_id FROM tasks WHERE frozen_after_restore=1 ORDER BY task_id")?;
    // Do not mutate the result set while stepping the statement.
    let ids = held
        .query_map([], |r| r.get::<_, u64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for raw in ids {
        let id = TaskId::new(raw).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, id)?.ok_or(StoreError::Corrupt)?;
        let observed = paused.get(&id).map(Vec::as_slice).unwrap_or_default();
        commit::restore_verified(db, &task, observed)?;
    }
    Ok(())
}
