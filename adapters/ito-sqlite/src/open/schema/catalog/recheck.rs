//! Only an accepted request can explain a check, even after its events
//! fall out of retention. Verify the old and current owners separately.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(super) fn validate(db: &Connection) -> Result<()> {
    for query in [
        "SELECT 1 FROM tasks t LEFT JOIN recheck_requests r
           ON r.task_id=t.task_id AND r.finished_seq IS NULL
         WHERE (t.recheck='idle')!=(r.task_id IS NULL) OR r.control_version!=t.control_version",
        "SELECT 1 FROM operations o LEFT JOIN recheck_requests r USING(operation_id)
          WHERE (o.kind='recheck')!=(r.task_id IS NOT NULL) OR r.task_id!=o.task_id",
        "SELECT 1 FROM recheck_requests r
           LEFT JOIN receipts a USING(operation_id,task_id,control_version)
           JOIN tasks t USING(task_id) JOIN executions x ON x.execution_id=r.execution_id
           JOIN event_cursor w ON w.singleton=1
           LEFT JOIN events e ON e.seq=a.seq LEFT JOIN events f ON f.seq=r.finished_seq
         WHERE a.seq IS NULL OR x.task_id!=r.task_id OR a.seq>w.high_water
           OR a.revision>t.revision OR r.control_version>t.control_version
           OR hex(a.fingerprint)!=printf('06%016X%016X',r.task_id,r.control_version-1)
           OR (a.seq>w.retained_after AND (e.kind IS NOT 'recheck' OR e.task_id IS NOT r.task_id
             OR e.control_version IS NOT r.control_version OR e.revision IS NOT a.revision
             OR e.frozen!=0 OR e.released!=0 OR e.recheck_requested!=1))
           OR r.finished_seq<=a.seq OR r.finished_seq>w.high_water
           OR (r.finished_seq>w.retained_after AND (f.task_id IS NOT r.task_id
             OR f.recheck_requested!=0 OR f.revision<=a.revision
             OR (f.control_version!=r.control_version AND f.control_version!=r.control_version+1)))",
        "SELECT 1 FROM events e LEFT JOIN recheck_requests r USING(task_id,control_version)
           LEFT JOIN receipts a USING(operation_id,task_id,control_version)
          WHERE (e.kind='recheck' AND a.seq IS NOT e.seq)
             OR (e.kind='rechecked' AND (r.finished_seq IS NOT e.seq OR e.creation!='ready'
                 OR e.completion IS NULL OR e.completion='incomplete'))
             OR e.recheck_requested!=(a.seq IS NOT NULL AND a.seq<=e.seq
                 AND (r.finished_seq IS NULL OR r.finished_seq>e.seq))",
        "SELECT 1 FROM tasks t JOIN executions x ON x.task_id=t.task_id AND x.active=1
         JOIN outbox o ON o.execution_id=x.execution_id AND o.kind='create'
         LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
         WHERE (t.recheck='scanning') != (a.check_intent IS NOT NULL
             AND a.dispatch_control_version=t.control_version AND t.checkpoint_serial IS NULL)",
        "SELECT 1 FROM attempts a JOIN executions x USING(execution_id)
           LEFT JOIN recheck_requests r ON r.task_id=x.task_id AND r.control_version=a.dispatch_control_version
           LEFT JOIN receipts p ON p.operation_id=r.operation_id
           LEFT JOIN events e ON e.task_id=x.task_id AND e.revision=a.dispatch_revision
         WHERE a.check_intent IS NOT NULL AND (p.revision IS NULL OR p.revision>=a.dispatch_revision
           OR (x.generation>1 AND a.restart_intent IS NOT a.check_intent)
           OR (e.seq IS NOT NULL AND (e.desired!=a.check_intent OR e.recheck_requested!=1)))",
    ]{
        if db.prepare(query)?.exists([])?{return Err(StoreError::Corrupt);}
    }
    Ok(())
}
