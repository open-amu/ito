//! Only live claims move. Historical receipts and mappings stay in place.

mod grant;
mod retirement;
pub(super) use grant::grant;
pub(crate) use retirement::retire;

use crate::{Result, StoreError, files, selection};
use ito_domain::{BindingId, CheckpointSerial, ExecutionId, Task};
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
    let fresh = next.execution().id.get();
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
    transfer(db, previous, next, || {
        one(db.execute(
            "INSERT INTO restarts(execution_id,origin,serial,manifest_id,selection_version,checkpoint_execution)
             VALUES (?1,?2,?3,?4,?5,?6)",
            [fresh, old.get(), serial.get(), manifest, selection_version, source],
        )?)
    })
}

fn transfer(
    db: &Connection,
    previous: &Task,
    next: &Task,
    record: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let old = previous.execution().id;
    let owner = next.execution();
    let fresh = owner.id.get();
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
    // An unanswered or absent create must not retire a binding.
    if retired != previous.writers().len() {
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
    record()?;
    // ON DELETE retires exactly the old auxiliary and payload claim rows.
    one(db.execute("DELETE FROM claims WHERE execution_id=?1", [old.get()])?)?;
    one(db.execute(
        "INSERT INTO claims(output_id,task_id,execution_id) VALUES(?1,?2,?3)",
        [next.download().output.get(), owner.task.get(), fresh],
    )?)?;
    files::insert(db, owner.id, &base)?;
    // Excluded payloads stay claimed even if the new binding never arrives.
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

pub(super) fn check_payloads(db: &Connection, execution: ExecutionId) -> Result<()> {
    check_payload_mapping(db, execution)?;
    selection::check_claims(db, execution)
}

/// An inherited layout must match every predecessor mapping even after release.
pub(crate) fn check_payload_mapping(db: &Connection, execution: ExecutionId) -> Result<()> {
    let mut mappings = db.prepare_cached(
        "SELECT 1 FROM execution_handoffs r WHERE r.execution_id=?1
           AND (r.manifest_id IS NULL OR EXISTS (SELECT 1 FROM payloads WHERE execution_id=r.origin))
           AND (SELECT count(*) FROM payloads WHERE execution_id=r.origin)
              =(SELECT count(*) FROM payloads WHERE execution_id=r.execution_id)
           AND NOT EXISTS (
               SELECT file_id,file_token FROM payloads WHERE execution_id=r.origin
               EXCEPT SELECT file_id,file_token FROM payloads WHERE execution_id=r.execution_id)",
    )?;
    let intact = mappings.exists([execution.get()])?;
    intact.then_some(()).ok_or(StoreError::Corrupt)
}

/// Restart installs a matched binding. A retirement carries only the
/// pending choice until a later create result supplies its binding.
pub(crate) fn inherit(
    db: &Connection,
    execution: ExecutionId,
    binding: Option<BindingId>,
) -> Result<()> {
    let fresh = execution.get();
    check_payloads(db, execution)?;
    one(db.execute(
        "INSERT INTO content_layouts(execution_id,binding_id,manifest_id,layout)
         SELECT r.execution_id,?2,l.manifest_id,l.layout FROM execution_handoffs r
         JOIN content_layouts l ON l.execution_id=r.selection_execution WHERE r.execution_id=?1",
        rusqlite::params![fresh, binding.map(BindingId::get)],
    )?)?;
    one(db.execute(
        "INSERT INTO selections(execution_id,manifest_id,selection_version,operation_id,member_count)
         SELECT r.execution_id,s.manifest_id,1,NULL,s.member_count FROM execution_handoffs r JOIN selections s
         ON s.execution_id=r.selection_execution AND s.selection_version=r.selection_version WHERE r.execution_id=?1",
        [fresh],
    )?)?;
    let copied = db.execute(
        "INSERT INTO selection_members(execution_id,selection_version,file_id)
         SELECT ?1,1,m.file_id FROM execution_handoffs r JOIN selection_members m ON m.execution_id=r.selection_execution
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
