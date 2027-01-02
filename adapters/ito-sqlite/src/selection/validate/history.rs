//! A command survives rejection, but only a current readback can authorize
//! its priorities. Old readbacks explain history without granting a fallback.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection, host: bool) -> Result<()> {
    // Earlier formats required an explicit pause. Once the first
    // pause or resume has been accepted, it supersedes the start.
    let initial = if host {
        "(SELECT 'pause' FROM host_tasks WHERE task_id=x.task_id AND paused=1
            AND operation_id<c.operation_id)"
    } else {
        "NULL"
    };
    for query in [
        // Interruption retires only an uncertain delivery. Even a stop
        // whose grant was never published must leave its own durable key.
        "SELECT 1 FROM control_actions a
         JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         JOIN content_layouts l USING(execution_id) JOIN selection_heads h USING(execution_id)
         WHERE a.state='interrupted' AND (t.desired!='removed' OR a.binding_id!=l.binding_id
           OR a.selection_version IS NOT h.pending_version OR NOT EXISTS (
              SELECT 1 FROM control_actions s WHERE s.kind='stop'
                AND s.execution_id=a.execution_id AND s.binding_id=a.binding_id
                AND s.issued_epoch=a.issued_epoch AND s.control_id>a.control_id))",
        // Every earlier key for this version and epoch must be unpublished.
        // Only the terminal action named by the rejection proves a refusal.
        "SELECT 1 FROM selection_rejections r
         JOIN selection_heads h USING(execution_id)
         JOIN content_layouts l USING(execution_id)
         LEFT JOIN control_actions a ON a.control_id=r.control_id
         WHERE r.selection_version=h.pending_version OR r.selection_version=h.confirmed_version
            OR r.issued_epoch>(SELECT store_epoch FROM store_meta WHERE singleton=1)
            OR (r.reason!='pin_failed' AND (
                a.control_id IS NULL OR a.kind!='select' OR a.state!=r.reason
                OR a.execution_id!=r.execution_id OR a.binding_id!=l.binding_id
                OR a.issued_epoch!=r.issued_epoch OR a.selection_version!=r.selection_version
                OR a.manifest_id!=l.manifest_id))
            OR EXISTS (SELECT 1 FROM control_actions x
                WHERE x.kind='select' AND x.execution_id=r.execution_id
                  AND x.selection_version=r.selection_version AND x.issued_epoch>=r.issued_epoch
                  AND (x.issued_epoch>r.issued_epoch OR x.control_id>r.control_id
                       OR (x.control_id IS NOT r.control_id AND x.state!='unpublished')))",
        // Only a replacement accepted before the first dispatch proves
        // that the previous version never needed a writer observation.
        &format!("SELECT 1 FROM selections s JOIN receipts c USING(operation_id)
         JOIN executions x USING(execution_id) JOIN selection_heads h USING(execution_id)
         LEFT JOIN attempts a ON a.execution_id=s.execution_id AND a.ordinal=1
         LEFT JOIN selections p ON p.execution_id=s.execution_id AND p.selection_version=s.selection_version-1
         LEFT JOIN receipts old ON old.operation_id=p.operation_id
         WHERE s.selection_version>1 AND (a.execution_id IS NULL OR c.control_version<=a.dispatch_control_version)
           AND (c.task_id!=x.task_id OR old.task_id IS NOT x.task_id
             OR old.operation_id>=c.operation_id OR old.control_version>=c.control_version
             OR old.revision>=c.revision OR old.seq>=c.seq OR c.revision>=a.dispatch_revision
             OR h.pending_version=p.selection_version OR h.confirmed_version=p.selection_version
             OR coalesce((SELECT kind FROM operations WHERE task_id=x.task_id AND operation_id<c.operation_id
                   AND kind IN ('pause','resume') ORDER BY operation_id DESC LIMIT 1), {initial}) IS NOT 'pause'
             OR EXISTS (SELECT 1 FROM selection_rejections r WHERE r.execution_id=p.execution_id
                        AND r.selection_version=p.selection_version)
             OR EXISTS (SELECT 1 FROM control_actions g WHERE g.execution_id=p.execution_id
                        AND g.kind='select' AND g.selection_version=p.selection_version))"),
        // Keep the old lower bound on confirmations for historical heads.
        // A shortfall can cover only the proven, never dispatched prefix.
        "SELECT 1 FROM selection_heads h
         WHERE h.confirmations<h.selection_version-h.rejections-(h.pending_version IS NOT NULL)
           AND NOT EXISTS (
              SELECT 1 FROM selections s JOIN receipts c USING(operation_id)
              LEFT JOIN attempts a ON a.execution_id=s.execution_id AND a.ordinal=1
              WHERE s.execution_id=h.execution_id AND s.selection_version=
                  h.selection_version-h.rejections-(h.pending_version IS NOT NULL)-h.confirmations+1
                AND (a.execution_id IS NULL OR c.control_version<=a.dispatch_control_version))",
        // Every version that could have reached the writer was confirmed
        // or rejected. A pending older version is a restored confirmation.
        "SELECT 1 FROM selections s JOIN selection_heads h USING(execution_id)
         JOIN content_layouts l USING(execution_id)
         LEFT JOIN selection_rejections r ON r.execution_id=s.execution_id
            AND r.selection_version=s.selection_version
         WHERE r.execution_id IS NULL
           AND (s.selection_version IS NOT h.pending_version OR s.selection_version<h.selection_version)
           AND NOT EXISTS (
              SELECT 1 FROM selections n JOIN receipts c USING(operation_id)
              LEFT JOIN attempts d ON d.execution_id=n.execution_id AND d.ordinal=1
              WHERE n.execution_id=s.execution_id AND n.selection_version=s.selection_version+1
                AND (d.execution_id IS NULL OR c.control_version<=d.dispatch_control_version))
           AND (s.selection_version>h.pending_version OR s.selection_version>h.confirmed_version
             OR (s.selection_version=h.selection_version AND h.confirmed_version IS NOT s.selection_version)
             OR NOT EXISTS (SELECT 1 FROM control_actions a WHERE a.execution_id=l.execution_id
                AND a.kind='select' AND a.state='applied' AND a.selection_version=s.selection_version
                AND a.binding_id=l.binding_id))",
        // A pending reply after removal or quarantine may be recorded as
        // applied while leaving the task unchanged. Do not count that reply
        // as the previous effective set. Released tombstones never reactivate.
        "SELECT 1 FROM selection_heads h JOIN content_layouts l USING(execution_id)
         JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE x.active=1 AND t.released=0 AND h.confirmed_version IS NOT (
            SELECT max(a.selection_version) FROM control_actions a
            WHERE a.execution_id=l.execution_id AND a.kind='select' AND a.state='applied'
              AND a.binding_id=l.binding_id AND a.selection_version IS NOT h.pending_version
              AND a.issued_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1))",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
