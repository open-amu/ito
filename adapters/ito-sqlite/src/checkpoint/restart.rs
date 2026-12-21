//! Only live claims move. Historical receipts and mappings stay in place.

mod grant;
pub(super) use grant::grant;

use crate::{Result, StoreError, files, selection};
use ito_domain::{BindingId, CheckpointSerial, Creation, ExecutionId, Task};
use ito_ports::store::History;
use rusqlite::{Connection, OptionalExtension};

fn one(changed: usize) -> Result<()> {
    if changed == 1 {
        Ok(())
    } else {
        Err(StoreError::Corrupt)
    }
}

pub(super) fn next_execution(db: &Connection, history: History) -> Result<ExecutionId> {
    db.query_row(
        "SELECT (store_epoch << 32) | (serial+1) FROM identity_sequence
         WHERE singleton=1 AND store_epoch=?1 AND serial<4294967295",
        [history.epoch.get()],
        |r| r.get(0),
    )
    .optional()?
    .and_then(ExecutionId::new)
    .ok_or(StoreError::OutOfRange)
}

pub(crate) fn handoff(
    db: &Connection,
    previous: &Task,
    next: &Task,
    serial: CheckpointSerial,
) -> Result<()> {
    let old = previous.execution().id;
    let owner = next.execution();
    let fresh = owner.id.get();
    let (source, manifest, selection_version) = if previous.rechecking() {
        db.query_row(
            "SELECT checkpoint_execution, manifest_id, selection_version
               FROM restarts WHERE execution_id=?1 AND serial=?2",
            [old.get(), serial.get()],
            |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, u64>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or(StoreError::StalePlan)?
    } else {
        let key = previous
            .confirmed_selection()
            .ok_or(StoreError::InvalidPlan)?;
        (
            old.get(),
            key.manifest_id.get(),
            key.selection_version.get(),
        )
    };
    let base = files::load(db, old)?.ok_or(StoreError::Corrupt)?;
    one(db.execute(
        "UPDATE identity_sequence SET serial=serial+1
         WHERE singleton=1 AND serial<4294967295 AND ((store_epoch<<32) | (serial+1))=?1",
        [fresh],
    )?)?;
    let retired = db.execute(
        "UPDATE bindings SET active=0 WHERE execution_id=?1 AND active=1",
        [old.get()],
    )?;
    // A proven absent create must not retire another writer's binding.
    if retired != usize::from(previous.creation() != Creation::Ready) {
        return Err(StoreError::Corrupt);
    }
    one(db.execute(
        "UPDATE executions SET active=0 WHERE execution_id=?1 AND active=1",
        [old.get()],
    )?)?;
    one(db.execute(
        "INSERT INTO executions(execution_id,task_id,generation,instance_id,instance_epoch,active)
         VALUES (?1,?2,?3,?4,?5,1)",
        [
            fresh,
            owner.task.get(),
            owner.generation.get(),
            owner.session.instance.get(),
            owner.session.epoch.get(),
        ],
    )?)?;
    one(db.execute(
        "INSERT INTO restarts(execution_id,origin,serial,manifest_id,selection_version,checkpoint_execution)
         VALUES (?1,?2,?3,?4,?5,?6)",
        [fresh, old.get(), serial.get(), manifest, selection_version, source],
    )?)?;
    // ON DELETE retires exactly the old auxiliary and payload claim rows.
    one(db.execute("DELETE FROM claims WHERE execution_id=?1", [old.get()])?)?;
    one(db.execute(
        "INSERT INTO claims(output_id,task_id,execution_id) VALUES(?1,?2,?3)",
        [next.download().output.get(), owner.task.get(), fresh],
    )?)?;
    files::insert(db, owner.id, &base)?;
    // Ownership follows the grant, even for payloads excluded by the latest
    // choice. The new binding can arrive arbitrarily late or never arrive.
    db.execute(
        "INSERT INTO payloads(execution_id,file_id,file_token)
         SELECT ?1,file_id,file_token FROM payloads WHERE execution_id=?2",
        [fresh, old.get()],
    )?;
    db.execute(
        "INSERT INTO payload_claims(execution_id,file_token)
         SELECT execution_id,file_token FROM payloads WHERE execution_id=?1",
        [fresh],
    )?;
    check_payloads(db, owner.id)?;
    one(db.execute(
        "UPDATE tasks SET checkpoint_serial=NULL
         WHERE task_id=?1 AND checkpoint_serial IS ?2",
        rusqlite::params![
            owner.task.get(),
            previous.checkpoint_serial().map(CheckpointSerial::get)
        ],
    )?)?;
    one(db.execute(
        "INSERT INTO outbox(execution_id,kind,state) VALUES (?1,'create','ready')",
        [fresh],
    )?)
}

/// Until a new layout is installed the complete inherited mapping must
/// match the predecessor in both directions, regardless of selection.
pub(super) fn check_payloads(db: &Connection, execution: ExecutionId) -> Result<()> {
    let intact = db
        .prepare_cached(
            "SELECT 1 FROM restarts r WHERE r.execution_id=?1
           AND EXISTS (SELECT 1 FROM payloads WHERE execution_id=r.origin)
           AND (SELECT count(*) FROM payloads WHERE execution_id=r.origin)
              =(SELECT count(*) FROM payloads WHERE execution_id=r.execution_id)
           AND NOT EXISTS (
               SELECT file_id,file_token FROM payloads WHERE execution_id=r.origin
               EXCEPT SELECT file_id,file_token FROM payloads WHERE execution_id=r.execution_id)",
        )?
        .exists([execution.get()])?;
    if !intact {
        return Err(StoreError::Corrupt);
    }
    selection::check_claims(db, execution)
}

/// Selection controls reference a real binding. Do not fabricate one on
/// dispatch. Install the inherited choice only together with matched evidence.
pub(crate) fn inherit(db: &Connection, execution: ExecutionId, binding: BindingId) -> Result<()> {
    let fresh = execution.get();
    check_payloads(db, execution)?;
    one(db.execute(
        "INSERT INTO content_layouts(execution_id,binding_id,manifest_id,layout)
         SELECT r.execution_id,?2,l.manifest_id,l.layout FROM restarts r
         JOIN content_layouts l ON l.execution_id=r.checkpoint_execution WHERE r.execution_id=?1",
        [fresh, binding.get()],
    )?)?;
    one(db.execute(
        "INSERT INTO selections(execution_id,manifest_id,selection_version,operation_id,member_count)
         SELECT r.execution_id,s.manifest_id,1,NULL,s.member_count FROM restarts r JOIN selections s
         ON s.execution_id=r.checkpoint_execution AND s.selection_version=r.selection_version WHERE r.execution_id=?1",
        [fresh],
    )?)?;
    let copied = db.execute(
        "INSERT INTO selection_members(execution_id,selection_version,file_id)
         SELECT ?1,1,m.file_id FROM restarts r JOIN selection_members m ON m.execution_id=r.checkpoint_execution
         AND m.selection_version=r.selection_version WHERE r.execution_id=?1",
        [fresh],
    )?;
    one(db.execute(
        "INSERT INTO selection_heads(execution_id,selection_version,pending_version,confirmations,rejections)
         SELECT execution_id,1,1,0,0 FROM selections
         WHERE execution_id=?1 AND selection_version=1 AND member_count=?2",
        rusqlite::params![fresh, copied],
    )?)
}
