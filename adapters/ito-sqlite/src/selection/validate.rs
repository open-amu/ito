//! A missing mapping, orphaned command or impossible acknowledgement must
//! fail preflight even if all earlier projection events were pruned.

use crate::{Result, StoreError, projection};
use ito_domain::TaskId;
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    for query in [
        "SELECT 1 FROM operations o LEFT JOIN selections s USING(operation_id)
            WHERE (o.kind='select')!=(s.operation_id IS NOT NULL)",
        "SELECT 1 FROM selections s WHERE s.member_count!=(SELECT count(*) FROM selection_members m
            WHERE m.execution_id=s.execution_id AND m.selection_version=s.selection_version)",
        "SELECT 1 FROM payloads p LEFT JOIN payload_claims c USING(execution_id,file_token)
            LEFT JOIN claims a USING(execution_id) WHERE (a.execution_id IS NULL)!=(c.file_token IS NULL)",
        "SELECT 1 FROM content_layouts l LEFT JOIN selection_heads h USING(execution_id)
            WHERE h.execution_id IS NULL
               OR h.selection_version!=(SELECT count(*) FROM selections s WHERE s.execution_id=l.execution_id)
               OR h.selection_version!=(SELECT max(s.selection_version) FROM selections s WHERE s.execution_id=l.execution_id)
               OR h.confirmations>(SELECT count(*) FROM control_actions a WHERE a.execution_id=l.execution_id
                    AND a.kind='select' AND a.state='applied')",
        // A newer choice requires a completed earlier one. Only a live,
        // confirmed head must also be backed by the current store history.
        "SELECT 1 FROM selections s JOIN selection_heads h USING(execution_id)
            JOIN content_layouts l USING(execution_id) JOIN executions x USING(execution_id)
            JOIN tasks t USING(task_id)
            WHERE (s.selection_version<h.selection_version OR h.confirmed=1)
              AND NOT EXISTS (SELECT 1 FROM control_actions a
                    WHERE a.execution_id=l.execution_id AND a.kind='select' AND a.state='applied'
                      AND a.selection_version=s.selection_version AND a.binding_id=l.binding_id
                      AND (t.released=1 OR s.selection_version<h.selection_version
                           OR a.issued_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1)))",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    let mut stmt = db.prepare(
        "SELECT x.task_id,l.binding_id FROM content_layouts l JOIN executions x USING(execution_id)",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
        let binding_id: u64 = row.get(1)?;
        let binding = task
            .writers()
            .bindings()
            .find(|b| b.id.get() == binding_id)
            .ok_or(StoreError::Corrupt)?;
        let status = task.selection().ok_or(StoreError::Corrupt)?;
        super::files(db, binding, status.key())?;
    }
    Ok(())
}
