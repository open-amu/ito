//! Cross-generation structure must remain valid after event retention.
//! The reader checks individual digests so a torn newest copy can fall back.

use crate::{Result, StoreError, projection};
use ito_domain::TaskId;
use rusqlite::Connection;

/// Every v8 source must be direct. Do not let migration reinterpret a
/// missing row as a crash during recheck.
pub(crate) fn verify_v8(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM restarts r LEFT JOIN checkpoints c
            ON c.execution_id=r.origin AND c.serial=r.serial
          WHERE c.selection_version IS NOT r.selection_version",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    if db
        .prepare(
            "SELECT 1 FROM restarts r LEFT JOIN selection_heads h ON h.execution_id=r.origin
         WHERE h.confirmed_version IS NOT r.selection_version OR h.pending_version IS NOT NULL",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    validate_inheritance(db, "origin")
}

/// The source view checks each edge against its predecessor. A valid
/// chain therefore ends at a direct source even after repeated crashes.
pub(crate) fn validate_sources(db: &Connection) -> Result<()> {
    let modern = db.table_exists(Some("main"), "retirements")?;
    let missing_source = if modern {
        "SELECT 1 FROM required_sources r LEFT JOIN restart_sources s USING(execution_id)
           LEFT JOIN retirements t USING(execution_id)
           LEFT JOIN checkpoints c ON c.execution_id=r.source AND c.serial=r.serial
          WHERE s.source IS NULL AND (t.execution_id IS NULL OR c.serial IS NULL)"
    } else {
        "SELECT 1 FROM required_sources r LEFT JOIN restart_sources s USING(execution_id)
          WHERE s.source IS NULL"
    };
    let ordinary = if db.table_exists(Some("main"), "recheck_requests")? {
        "a.check_intent IS NOT 'paused'"
    } else {
        "1"
    };
    for query in [
        "SELECT 1 FROM restarts r LEFT JOIN restart_links l USING(execution_id)
          WHERE l.execution_id IS NULL",
        missing_source,
        "SELECT 1 FROM checkpoints c JOIN executions x USING(execution_id)
          WHERE x.active=0 AND NOT EXISTS (
            SELECT 1 FROM required_sources r WHERE r.source=c.execution_id)",
        &format!("SELECT 1 FROM attempts a JOIN executions x USING(execution_id)
           LEFT JOIN restarts r USING(execution_id)
           LEFT JOIN events e ON e.task_id=x.task_id AND e.revision=a.dispatch_revision
          WHERE x.generation>1 AND a.dispatch_revision IS NOT NULL
            AND (a.restart_intent IS NULL OR (r.execution_id IS NULL AND {ordinary} AND a.restart_intent!='run')
              OR (e.seq IS NOT NULL AND (e.desired!=a.restart_intent OR
                 e.kind!=CASE WHEN r.execution_id IS NULL THEN 'dispatch' ELSE 'restart' END)))"),
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    validate_inheritance(db, "checkpoint_execution")
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    let handoffs = if db.table_exists(Some("main"), "retirements")? {
        "execution_handoffs"
    } else {
        "restarts"
    };
    for query in [
        &format!("SELECT 1 FROM executions x LEFT JOIN {handoffs} r USING(execution_id)
         WHERE (x.generation>1)!=(r.execution_id IS NOT NULL)
            OR (x.active=0)!=EXISTS(SELECT 1 FROM {handoffs} s WHERE s.origin=x.execution_id)"),
        "SELECT 1 FROM executions x JOIN tasks t USING(task_id)
         WHERE x.active=1 AND t.checkpoint_serial IS NOT
           (SELECT max(serial) FROM checkpoints c WHERE c.execution_id=x.execution_id)",
        "SELECT 1 FROM checkpoints GROUP BY execution_id HAVING count(*)>2",
        "SELECT 1 FROM checkpoints c LEFT JOIN content_layouts l USING(execution_id)
         WHERE l.binding_id IS NOT c.binding_id",
        &format!("SELECT 1 FROM {handoffs} r JOIN executions x USING(execution_id)
         JOIN executions p ON p.execution_id=r.origin
         WHERE p.task_id!=x.task_id OR p.generation+1!=x.generation
           OR p.instance_id!=x.instance_id OR p.instance_epoch>=x.instance_epoch
           OR EXISTS (SELECT 1 FROM bindings WHERE execution_id=p.execution_id AND active=1)"),
        &format!("SELECT 1 FROM selections s LEFT JOIN {handoffs} r USING(execution_id)
         WHERE (s.operation_id IS NULL AND (r.manifest_id IS NULL OR s.selection_version!=1))
            OR (s.operation_id IS NOT NULL AND s.selection_version=1
                AND EXISTS (SELECT 1 FROM restarts WHERE execution_id=s.execution_id))"),
        &format!("SELECT 1 FROM {handoffs} r LEFT JOIN file_manifests f USING(execution_id)
         LEFT JOIN file_manifests p ON p.execution_id=r.origin
         WHERE f.execution_id IS NULL OR p.execution_id IS NULL
            OR p.container_token!=f.container_token OR p.root_token!=f.root_token
            OR p.file_count!=f.file_count OR EXISTS(
               SELECT ordinal,path,comparison_key,kind,file_token FROM artifacts WHERE execution_id=r.origin
               EXCEPT SELECT ordinal,path,comparison_key,kind,file_token FROM artifacts WHERE execution_id=r.execution_id)"),
        // Claims transfer before a binding exists. Prior payloads remain
        // reserved even if excluded from the last confirmed selection.
        &format!("SELECT 1 FROM {handoffs} r JOIN payloads p ON p.execution_id=r.origin
         LEFT JOIN payloads n ON n.execution_id=r.execution_id
              AND n.file_id=p.file_id AND n.file_token=p.file_token
         WHERE n.file_id IS NULL"),
        // Until the layout is installed, inheritance is the only valid
        // source of a mapping. No additional tokens may appear.
        &format!("SELECT 1 FROM payloads n LEFT JOIN content_layouts l USING(execution_id)
         LEFT JOIN {handoffs} r USING(execution_id)
         LEFT JOIN payloads p ON p.execution_id=r.origin
              AND p.file_id=n.file_id AND p.file_token=n.file_token
         WHERE l.execution_id IS NULL AND p.file_id IS NULL"),
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    // Selection validation rebuilds bound executions. Also verify the
    // dispatch intent and candidate source before a binding exists.
    let mut lookup = db.prepare(
        "SELECT x.task_id FROM executions x LEFT JOIN content_layouts l USING(execution_id)
          WHERE x.generation>1 AND x.active=1 AND l.execution_id IS NULL",
    )?;
    let mut rows = lookup.query([])?;
    while let Some(row) = rows.next()? {
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
        if task.needs_full_recheck() && task.latest_selection().is_some() {
            crate::selection::validate_default(db, task.execution().id)?;
        }
    }
    Ok(())
}

// The v8 preflight compares the immediate predecessor. From v9 on,
// compare the immutable selection installed by the actual source instead.
fn validate_inheritance(db: &Connection, source: &str) -> Result<()> {
    let sql = format!(
        "SELECT 1 FROM restarts r JOIN content_layouts l USING(execution_id)
         JOIN content_layouts p ON p.execution_id=r.{source}
         WHERE l.layout!=p.layout OR l.manifest_id!=r.manifest_id
           OR EXISTS(SELECT file_id FROM selection_members WHERE execution_id=r.{source} AND selection_version=r.selection_version
              EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1)
           OR EXISTS(SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1
              EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.{source} AND selection_version=r.selection_version)"
    );
    if db.prepare(&sql)?.exists([])? {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
