//! Cross-generation structure must remain valid after event retention.
//! The reader checks individual digests so a torn newest copy can fall back.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    for query in [
        "SELECT 1 FROM executions x LEFT JOIN restarts r USING(execution_id)
         WHERE (x.generation>1)!=(r.execution_id IS NOT NULL)
            OR (x.active=0)!=EXISTS(SELECT 1 FROM restarts s WHERE s.origin=x.execution_id)",
        "SELECT 1 FROM executions x JOIN tasks t USING(task_id)
         WHERE x.active=1 AND t.checkpoint_serial IS NOT
           (SELECT max(serial) FROM checkpoints c WHERE c.execution_id=x.execution_id)",
        "SELECT 1 FROM checkpoints GROUP BY execution_id HAVING count(*)>2",
        "SELECT 1 FROM checkpoints c LEFT JOIN content_layouts l USING(execution_id)
         WHERE l.binding_id IS NOT c.binding_id",
        "SELECT 1 FROM restarts r JOIN executions x USING(execution_id)
         JOIN executions p ON p.execution_id=r.origin LEFT JOIN checkpoints c
           ON c.execution_id=p.execution_id AND c.serial=r.serial
         WHERE p.task_id!=x.task_id OR p.generation+1!=x.generation
           OR p.instance_id!=x.instance_id OR p.instance_epoch>=x.instance_epoch
           OR c.selection_version IS NOT r.selection_version
           OR EXISTS (SELECT 1 FROM bindings WHERE execution_id=p.execution_id AND active=1)",
        "SELECT 1 FROM selections s JOIN executions x USING(execution_id)
         WHERE (s.operation_id IS NULL)!=(x.generation>1 AND s.selection_version=1)",
        "SELECT 1 FROM restarts r LEFT JOIN file_manifests f USING(execution_id)
         LEFT JOIN file_manifests p ON p.execution_id=r.origin
         WHERE f.execution_id IS NULL OR p.execution_id IS NULL
            OR p.container_token!=f.container_token OR p.root_token!=f.root_token
            OR p.file_count!=f.file_count OR EXISTS(
               SELECT ordinal,path,comparison_key,kind,file_token FROM artifacts WHERE execution_id=r.origin
               EXCEPT SELECT ordinal,path,comparison_key,kind,file_token FROM artifacts WHERE execution_id=r.execution_id)",
        // Claims transfer before a binding exists. Prior payloads remain
        // reserved even if excluded from the last confirmed selection.
        "SELECT 1 FROM restarts r JOIN payloads p ON p.execution_id=r.origin
         LEFT JOIN payloads n ON n.execution_id=r.execution_id
              AND n.file_id=p.file_id AND n.file_token=p.file_token
         WHERE n.file_id IS NULL",
        // Until the layout is installed, inheritance is the only valid
        // source of a mapping. No additional tokens may appear.
        "SELECT 1 FROM payloads n LEFT JOIN content_layouts l USING(execution_id)
         LEFT JOIN restarts r USING(execution_id)
         LEFT JOIN payloads p ON p.execution_id=r.origin
              AND p.file_id=n.file_id AND p.file_token=n.file_token
         WHERE l.execution_id IS NULL AND p.file_id IS NULL",
        "SELECT 1 FROM restarts r JOIN content_layouts l USING(execution_id)
         JOIN content_layouts p ON p.execution_id=r.origin
         WHERE l.layout!=p.layout OR l.manifest_id!=r.manifest_id
           OR EXISTS(SELECT file_id FROM selection_members WHERE execution_id=r.origin AND selection_version=r.selection_version
              EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1)
           OR EXISTS(SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1
              EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.origin AND selection_version=r.selection_version)"
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
