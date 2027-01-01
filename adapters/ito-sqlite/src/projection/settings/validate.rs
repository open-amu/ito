//! No edit may borrow a receipt, an execution or an anchor from another
//! owner. The immutable operands outlive both retention and file release.

use crate::{Result, StoreError, projection::queue};
use ito_ports::acceptance::{QueueMove, TaskSetting};
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    crate::checkpoint::sharing::validate_intents(db)?;
    queue::validate(db)?;
    for query in [
        "SELECT 1 FROM operations o LEFT JOIN task_edits i USING(operation_id,task_id)
          LEFT JOIN receipts r USING(operation_id)
          WHERE (o.kind='configure_task')!=(i.operation_id IS NOT NULL)
             OR (o.kind='configure_task')!=(substr(r.fingerprint,1,1)=X'09')",
        "SELECT 1 FROM task_edits i
         LEFT JOIN operations o USING(operation_id,task_id)
         LEFT JOIN receipts r USING(operation_id,task_id,principal_id,control_version)
         LEFT JOIN operations p ON p.task_id=i.task_id AND p.kind='create'
         JOIN tasks t ON t.task_id=i.task_id JOIN event_cursor w ON w.singleton=1
         JOIN store_meta m ON m.singleton=1 LEFT JOIN events e ON e.seq=r.seq
         WHERE o.kind IS NOT 'configure_task' OR o.principal_id IS NOT p.principal_id
            OR p.operation_id>=o.operation_id OR r.profile_id IS NOT m.profile_id
            OR r.store_epoch>m.store_epoch OR i.control_version>t.control_version
            OR r.revision>t.revision OR r.seq>t.updated_seq OR r.seq>w.high_water
            OR hex(r.fingerprint)!=printf('09%016X%016X',i.task_id,i.control_version-1)
            OR (r.seq>w.retained_after AND (e.kind IS NOT 'configure_task'
                OR e.task_id IS NOT i.task_id OR e.control_version IS NOT i.control_version
                OR e.revision IS NOT r.revision))",
        "SELECT 1 FROM events e LEFT JOIN task_edits i USING(task_id,control_version)
         LEFT JOIN receipts r USING(operation_id,task_id,control_version)
         WHERE e.kind='configure_task' AND r.seq IS NOT e.seq",
        "SELECT 1 FROM task_edits a JOIN receipts r USING(operation_id,task_id)
         JOIN receipts b ON b.operation_id=(
             SELECT operation_id FROM task_edits
              WHERE task_id=a.task_id AND control_version>a.control_version
              ORDER BY control_version LIMIT 1)
         WHERE b.operation_id<=a.operation_id OR b.revision<=r.revision OR b.seq<=r.seq",
    ] {
        if db.prepare(query)?.exists([])? {
            return Err(StoreError::Corrupt);
        }
    }
    let mut records = db.prepare("SELECT * FROM task_edit_records")?;
    let mut rows = records.query([])?;
    while let Some(row) = rows.next()? {
        let valid = match super::read(row)? {
            TaskSetting::Queue(QueueMove::Before(anchor)) => db
                .prepare_cached(
                    "SELECT 1 FROM operations WHERE task_id=?1 AND kind='create'
                   AND principal_id=?2 AND operation_id<?3",
                )?
                .exists([
                    anchor.get(),
                    row.get("principal_id")?,
                    row.get("operation_id")?,
                ])?,
            // An inherited selection can later be replaced at version one.
            // Never reinterpret its mask against that replacement.
            TaskSetting::Files { execution, .. } => db
                .prepare_cached("SELECT 1 FROM executions WHERE task_id=?1 AND execution_id=?2")?
                .exists([row.get("task_id")?, execution.get()])?,
            TaskSetting::Queue(_) | TaskSetting::Limits(_) | TaskSetting::Trackers(_) => true,
            TaskSetting::Sharing(_) => false,
        };
        if !valid {
            return Err(StoreError::Corrupt);
        }
    }
    crate::sources::validate_edits(db)?;
    crate::watch::validate_setting_events(db)
}
