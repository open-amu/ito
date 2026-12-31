//! Session exits replace a stop proof or authorize a direct handoff.
//! Neither use can survive without the matching committed transition.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    for query in [
        // The restart chain verifies the exact successor and selection.
        // Its execution may have retired and the original bitmap may be gone.
        "SELECT 1 FROM session_exits e LEFT JOIN session_exit_history h USING(execution_id,binding_id)
         LEFT JOIN restarts r ON r.origin=e.execution_id
         WHERE h.execution_id IS NULL OR h.writing!=0
            OR EXISTS (SELECT 1 FROM claims WHERE execution_id=e.execution_id)
            OR (e.purpose='release' AND (h.executing!=1 OR h.released!=1
                OR EXISTS (SELECT 1 FROM claims WHERE task_id=h.task_id)))
            OR (e.purpose='restart' AND (h.executing!=0 OR r.checkpoint_execution IS NOT e.execution_id))",
        // A stop may not have a child count or even an action yet. Check
        // these writers as well, including when the exit row itself is lost.
        "SELECT 1 FROM bindings b JOIN executions x USING(execution_id)
         LEFT JOIN session_exits e USING(execution_id,binding_id)
         WHERE x.active=1 AND b.active=0 AND e.execution_id IS NULL AND NOT EXISTS (
             SELECT 1 FROM control_actions a WHERE a.binding_id=b.binding_id AND a.state='drained')",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}

// An unanswered create stays uncertain forever. Every closed execution
// with that result needs its own immutable exit, in both directions.
pub(super) fn validate_creates(db: &Connection) -> Result<()> {
    // Before v14 a committed exit was the only way to retire an
    // unanswered attempt. A retirement now carries its own immutable edge.
    let retirement = if db.table_exists(Some("main"), "retirements")? {
        "AND NOT EXISTS (SELECT 1 FROM retirement_links r WHERE r.origin=o.execution_id)"
    } else {
        ""
    };
    for query in [
        "SELECT 1 FROM create_exits e LEFT JOIN committed_create_exits c USING(execution_id,attempt)
         WHERE c.execution_id IS NULL",
        &format!("SELECT 1 FROM outbox o JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
          WHERE o.kind='create' AND o.state='uncertain' AND (x.active=0 OR t.released=1)
            AND NOT EXISTS (SELECT 1 FROM create_exits e
              WHERE e.execution_id=o.execution_id AND e.attempt=o.last_attempt) {retirement}"),
        "SELECT 1 FROM create_exits e JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
          JOIN event_cursor w ON w.singleton=1
          WHERE e.purpose='release' AND t.updated_seq>w.retained_after AND NOT EXISTS (
            SELECT 1 FROM events v WHERE v.seq=t.updated_seq AND v.task_id=t.task_id
              AND v.revision=t.revision AND v.control_version=t.control_version
              AND v.kind='released' AND v.creation='uncertain' AND v.desired='removed' AND v.released=1)",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    // No layout and no restart edge means neither older validator
    // reconstructs this task. Also check the counters after log pruning.
    let mut initial = db.prepare(
        "SELECT task_id FROM create_exits JOIN executions USING(execution_id)
         WHERE purpose='release' AND generation=1",
    )?;
    let mut rows = initial.query([])?;
    while let Some(row) = rows.next()? {
        let task_id = ito_domain::TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        crate::projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
    }
    Ok(())
}

pub(super) fn validate_reviews(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM exit_reviews r JOIN executions x USING(execution_id)
          JOIN tasks t USING(task_id) JOIN principals p ON p.principal_id=r.principal_id
          JOIN attempts a ON a.execution_id=r.execution_id AND a.attempt=r.attempt
          JOIN outbox o ON o.effect_id=a.effect_id
          WHERE p.authorization<r.authorization OR t.revision<r.revision OR o.kind!='create'
             OR NOT EXISTS(SELECT 1 FROM operations i WHERE i.task_id=x.task_id
                AND i.kind='create' AND i.principal_id=p.principal_id)",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
