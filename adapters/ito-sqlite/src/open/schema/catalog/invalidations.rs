//! An invalidation must sit between a complete retirement and the first
//! dispatch. A pruned event cannot restore coverage in a later successor.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    // The first repair seal collects its predecessor's bitmap. The
    // retirement keeps its source identity after that slot is gone.
    for query in [
        "SELECT 1 FROM completion_invalidations i JOIN retirements r USING(execution_id)
          JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
          JOIN event_cursor w ON w.singleton=1 LEFT JOIN events e ON e.seq=i.event_seq
          LEFT JOIN events p ON p.seq=r.event_seq
          LEFT JOIN task_metainfo m ON m.task_id=x.task_id
          LEFT JOIN checkpoints k ON k.execution_id=r.meter_execution AND k.serial=r.meter_serial
         WHERE i.revision<=r.revision OR i.revision>t.revision
           OR i.event_seq<=r.event_seq OR i.event_seq>w.high_water
           OR i.piece_index NOT BETWEEN 0 AND 1048575
           OR (k.piece_count IS NOT NULL AND i.piece_index>=k.piece_count)
           OR r.selection_execution IS NULL OR r.meter_execution IS NULL
           OR m.origin IS NULL OR m.origin NOT IN ('admitted','supplied')
           OR (p.seq IS NOT NULL AND (p.completion IS NULL OR p.completion='incomplete'))
           OR EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=i.execution_id
                       AND a.dispatch_revision<=i.revision)
           OR (i.event_seq>w.retained_after AND (
               e.task_id IS NOT x.task_id OR e.revision IS NOT i.revision
               OR e.kind IS NOT 'checkpoint' OR e.creation IS NOT 'ready'
               OR e.control_version<r.control_version OR e.control_version>t.control_version
               OR e.frozen!=0 OR e.released!=0 OR e.latest_selection_version IS NOT 1
               OR e.selection_status IS NOT 'pending' OR e.selection_version IS NOT 1
               OR e.manifest_id IS NOT r.manifest_id OR e.completion IS NOT NULL
               OR e.desired='removed'))",
        "SELECT 1 FROM events e WHERE e.kind='checkpoint' AND e.creation='ready'
          AND NOT EXISTS (SELECT 1 FROM completion_invalidations i WHERE i.event_seq=e.seq)",
        "SELECT 1 FROM completion_invalidations i JOIN executions bad USING(execution_id)
          JOIN tasks t USING(task_id) JOIN executions x ON x.task_id=t.task_id AND x.active=1
          LEFT JOIN retirements r ON r.execution_id=x.execution_id
          LEFT JOIN restarts s ON s.execution_id=x.execution_id
          JOIN executions source ON source.execution_id=coalesce(r.meter_execution,s.checkpoint_execution)
         WHERE t.completion IS NOT NULL AND t.checkpoint_serial IS NULL
          AND source.generation<bad.generation",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
