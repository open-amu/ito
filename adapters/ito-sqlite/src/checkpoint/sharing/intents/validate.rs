//! Check durable links in both directions. A pruned event must not
//! make an older request or a compromised control version authoritative.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub(crate) fn validate_intents(db: &Connection) -> Result<()> {
    for query in [
        "SELECT 1 FROM receipts r JOIN operations o USING(operation_id)
          WHERE (substr(r.fingerprint,1,1)=X'07')!=(o.kind='configure_sharing')",
        "SELECT 1 FROM sharing_intents i JOIN receipts r USING(operation_id)
         JOIN tasks t ON t.task_id=i.task_id JOIN event_cursor w ON w.singleton=1
         LEFT JOIN events e ON e.seq=i.stop_seq
         LEFT JOIN receipts s ON s.operation_id=(SELECT n.operation_id FROM sharing_intents n
           WHERE n.task_id=i.task_id AND n.control_version>i.control_version
           ORDER BY n.control_version LIMIT 1)
         WHERE s.seq<=coalesce(i.stop_seq,r.seq) OR s.revision<=coalesce(i.stop_revision,r.revision)
         OR (i.stop_seq IS NOT NULL AND (
           i.stop_revision<=r.revision OR i.stop_revision>t.revision
           OR i.stop_seq<=r.seq OR i.stop_seq>t.updated_seq
           OR (i.stop_seq>w.retained_after AND (e.task_id IS NOT i.task_id
               OR e.revision IS NOT i.stop_revision OR e.control_version<i.control_version
               OR e.kind NOT IN ('checkpoint','sharing_configured','sharing_disable')))))",
        "SELECT 1 FROM operations o LEFT JOIN sharing_intents i USING(operation_id)
          WHERE (o.kind='configure_sharing')!=(i.control_version IS NOT NULL AND i.control_version>1)
             OR i.task_id!=o.task_id",
        "SELECT 1 FROM sharing_intents i LEFT JOIN operations o USING(operation_id,task_id)
          LEFT JOIN receipts r USING(operation_id,task_id,control_version,principal_id)
          LEFT JOIN operations p ON p.task_id=i.task_id AND p.kind='create'
          JOIN tasks t ON t.task_id=i.task_id JOIN event_cursor w ON w.singleton=1
          JOIN store_meta m ON m.singleton=1
          LEFT JOIN events e ON e.seq=r.seq
         WHERE r.profile_id IS NOT m.profile_id OR r.store_epoch>m.store_epoch
            OR o.principal_id IS NOT p.principal_id
            OR i.control_version>t.control_version OR r.revision>t.revision OR r.seq>w.high_water
            OR (i.control_version=1 AND (o.kind!='create' OR NOT EXISTS(
                SELECT 1 FROM host_tasks WHERE operation_id=i.operation_id)))
            OR (i.control_version>1 AND (o.kind!='configure_sharing'
                OR hex(r.fingerprint)!=printf('07%016X%016X',i.task_id,i.control_version-1)
                OR (r.seq>w.retained_after AND (e.kind IS NOT 'configure_sharing'
                    OR e.task_id IS NOT i.task_id OR e.control_version IS NOT i.control_version
                    OR e.revision IS NOT r.revision OR e.released!=0
                    OR e.desired='removed' OR e.recheck_requested!=0))))",
        "SELECT 1 FROM events e LEFT JOIN sharing_intents i USING(task_id,control_version)
          LEFT JOIN receipts r USING(operation_id,task_id,control_version)
          WHERE e.kind='configure_sharing' AND (r.seq IS NOT e.seq OR i.control_version=1)",
        "SELECT 1 FROM sharing_settings s WHERE s.policy!=(
           SELECT i.policy FROM sharing_intents i
            WHERE i.task_id=s.task_id AND i.control_version<=s.control_version
            ORDER BY i.control_version DESC LIMIT 1)",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    let mut records = db.prepare("SELECT * FROM sharing_records")?;
    let mut rows = records.query([])?;
    while let Some(row) = rows.next()? {
        super::read(row)?;
    }
    crate::watch::validate_sharing_events(db)
}
