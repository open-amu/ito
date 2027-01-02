//! The original custody transfer, selection and event remain verifiable
//! even after later dispatches, changes of intent and event pruning.

use crate::{Result, StoreError, sources::metainfo};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    metainfo::validate(db)?;
    for query in [
        "SELECT 1 FROM retirements r LEFT JOIN retirement_links l USING(execution_id)
         JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE l.execution_id IS NULL OR r.revision>t.revision OR r.control_version>t.control_version
           OR EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=x.execution_id
             AND (a.dispatch_revision<=r.revision OR a.dispatch_control_version<r.control_version))
           OR EXISTS (SELECT 1 FROM retirements old WHERE old.execution_id=r.origin
             AND (old.revision>=r.revision OR old.control_version>r.control_version))
           OR EXISTS (SELECT 1 FROM claims WHERE execution_id=r.origin)",
        "SELECT 1 FROM retirements r JOIN executions x USING(execution_id)
         JOIN event_cursor w ON w.singleton=1 LEFT JOIN events e ON e.seq=r.event_seq
         WHERE r.event_seq>w.high_water OR (r.event_seq>w.retained_after AND (
              e.task_id IS NOT x.task_id OR e.kind IS NOT 'retire' OR e.desired IS NOT r.intent
           OR e.revision IS NOT r.revision OR e.control_version IS NOT r.control_version
           OR e.manifest_id IS NOT r.manifest_id OR e.creation IS NOT 'ready'))",
        "SELECT 1 FROM events e WHERE e.kind='retire' AND NOT EXISTS (
            SELECT 1 FROM retirements r WHERE r.event_seq=e.seq)",
        "SELECT 1 FROM retirements r JOIN execution_handoffs h USING(execution_id)
         LEFT JOIN content_layouts l USING(execution_id)
         LEFT JOIN content_layouts p ON p.execution_id=r.layout_execution
         WHERE (l.execution_id IS NOT NULL AND p.execution_id IS NOT NULL
                AND (l.layout!=p.layout OR l.manifest_id!=p.manifest_id))
            OR (h.selection_execution IS NOT NULL AND l.execution_id IS NULL
                AND EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=r.execution_id))",
        // A new receipt can replace the default only before the first send.
        "SELECT 1 FROM retirements r JOIN selections s USING(execution_id)
         JOIN executions x USING(execution_id) LEFT JOIN receipts c USING(operation_id)
         LEFT JOIN task_metainfo m ON m.task_id=x.task_id
         WHERE r.selection_execution IS NOT NULL AND s.selection_version=1 AND s.operation_id IS NOT NULL
           AND (c.task_id IS NOT x.task_id OR c.control_version<=r.control_version
             OR c.revision<=r.revision OR m.origin IS NULL OR m.origin NOT IN ('admitted','supplied')
             OR EXISTS(SELECT 1 FROM attempts a WHERE a.execution_id=r.execution_id
                       AND a.ordinal=1 AND (a.dispatch_control_version<c.control_version
                                           OR a.dispatch_revision<=c.revision)))",
        "SELECT 1 FROM execution_handoffs r JOIN retirements t USING(execution_id)
         JOIN selections s USING(execution_id)
         WHERE r.selection_execution IS NOT NULL AND s.selection_version=1 AND s.operation_id IS NULL AND (
            EXISTS (SELECT file_id FROM selection_members WHERE execution_id=r.selection_execution
                     AND selection_version=r.selection_version
                    EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1)
         OR EXISTS (SELECT file_id FROM selection_members WHERE execution_id=r.execution_id AND selection_version=1
                    EXCEPT SELECT file_id FROM selection_members WHERE execution_id=r.selection_execution
                     AND selection_version=r.selection_version))",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
