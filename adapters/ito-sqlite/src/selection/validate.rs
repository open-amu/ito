//! A missing mapping, orphaned command or impossible acknowledgement must
//! fail preflight even if all earlier projection events were pruned.

mod history;

use crate::{Result, StoreError, projection};
use ito_domain::{Desired, SelectionStatus, TaskId};
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    let host = db.table_exists(Some("main"), "host_tasks")?;
    let commands = if host {
        "SELECT 1 FROM operations o LEFT JOIN selections s USING(operation_id)
           LEFT JOIN host_tasks h USING(operation_id)
         WHERE (o.kind='select' OR h.task_id IS NOT NULL)!=(s.operation_id IS NOT NULL)"
    } else {
        "SELECT 1 FROM operations o LEFT JOIN selections s USING(operation_id)
         WHERE (o.kind='select')!=(s.operation_id IS NOT NULL)"
    };
    for query in [
        commands,
        "SELECT 1 FROM selections s WHERE s.member_count!=(SELECT count(*) FROM selection_members m
            WHERE m.execution_id=s.execution_id AND m.selection_version=s.selection_version)",
        "SELECT 1 FROM payloads p LEFT JOIN payload_claims c USING(execution_id,file_token)
            LEFT JOIN claims a USING(execution_id) WHERE (a.execution_id IS NULL)!=(c.file_token IS NULL)",
        "SELECT 1 FROM selection_rejections r JOIN executions x USING(execution_id)
            JOIN event_cursor c ON c.singleton=1 LEFT JOIN events e ON e.seq=r.event_seq
            WHERE r.event_seq>c.high_water OR (r.event_seq>c.retained_after AND
              (e.task_id IS NOT x.task_id OR e.rejected_version IS NOT r.selection_version))",
        "SELECT 1 FROM content_layouts l LEFT JOIN selection_heads h USING(execution_id)
            WHERE h.execution_id IS NULL
               OR h.selection_version!=(SELECT count(*) FROM selections s WHERE s.execution_id=l.execution_id)
               OR h.selection_version!=(SELECT max(s.selection_version) FROM selections s WHERE s.execution_id=l.execution_id)
               OR h.confirmations>(SELECT count(*) FROM control_actions a WHERE a.execution_id=l.execution_id
                    AND a.binding_id=l.binding_id AND a.kind='select' AND a.state='applied')
               OR h.rejections!=(SELECT count(*) FROM selection_rejections r WHERE r.execution_id=l.execution_id)",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    history::validate(db, host)?;
    let mut stmt = db.prepare(
        "SELECT x.task_id,l.binding_id FROM content_layouts l JOIN executions x USING(execution_id) WHERE x.active=1",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
        let Some(binding_id) = row.get::<_, Option<u64>>(1)? else {
            super::preselection::validate(db, &task)?;
            continue;
        };
        let binding = task
            .writers()
            .bindings()
            .find(|b| b.id.get() == binding_id)
            .ok_or(StoreError::Corrupt)?;
        // Always check the original layout, even if all choices were
        // rejected. A fallback may carry a different set of physical pins.
        let latest = task.latest_selection().ok_or(StoreError::Corrupt)?;
        super::files(db, binding, latest)?;
        // Only a removed or frozen task may ignore the current delivery's
        // full readback. Otherwise an applied pending key would be reissued.
        if let Some(SelectionStatus::Pending(key)) = task.selection()
            && task.desired() != Desired::Removed
            && !task.is_frozen()
            && db
                .prepare_cached(
                    "SELECT 1 FROM control_actions WHERE kind='select' AND state='applied'
                 AND execution_id=?1 AND selection_version=?2
                 AND issued_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1)",
                )?
                .exists([task.execution().id.get(), key.selection_version.get()])?
        {
            return Err(StoreError::Corrupt);
        }
        let effective = task.selection().map(SelectionStatus::key);
        if let Some(key) = effective
            && key != latest
        {
            super::files(db, binding, key)?;
        }
        if let Some(key) = task.confirmed_selection()
            && Some(key) != effective
            && key != latest
        {
            super::files(db, binding, key)?;
        }
    }
    Ok(())
}
