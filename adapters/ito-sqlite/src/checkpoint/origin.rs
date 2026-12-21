//! Follow only the immutable restart edge. A later change of selected
//! files cannot change the identity, generation or layout of this source.

use super::{Group, record, restart, scope};
use crate::{Result, StoreError};
use ito_domain::{
    Attempt, Binding, BindingId, CheckpointSerial, CreateAttempt, Desired, Download, Execution,
    ExecutionId, Generation, InstanceEpoch, ManifestId, Revision, SelectionKey, SelectionVersion,
    Session, Task,
};
use ito_ports::{checkpoint::Checkpoint, store::History};
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn rebuild(
    db: &Connection,
    download: Download,
    attempt: CreateAttempt,
    revision: Revision,
) -> Result<Task> {
    let mut lookup = db.prepare_cached(
        "SELECT r.*,a.* FROM restarts r JOIN attempts a USING(execution_id)
          WHERE r.execution_id=?1 AND a.attempt=?2",
    )?;
    let mut rows = lookup.query([attempt.execution.id.get(), attempt.number.get()])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    let manifest_id = ManifestId::new(row.get("manifest_id")?).ok_or(StoreError::Corrupt)?;
    // v8 preflight reads the old schema. Every v8 grant was paused and
    // named the immediately preceding execution as its checkpoint source.
    let (source, intent) = if row.as_ref().column_index("restart_intent").is_ok() {
        let intent = match row.get::<_, Option<String>>("restart_intent")?.as_deref() {
            Some("run") => Desired::Run,
            Some("paused") => Desired::Paused,
            _ => return Err(StoreError::Corrupt),
        };
        (row.get::<_, Option<u64>>("checkpoint_execution")?, intent)
    } else {
        (None, Desired::Paused)
    };
    let source =
        ExecutionId::new(source.unwrap_or(row.get("origin")?)).ok_or(StoreError::Corrupt)?;
    Task::rebuild_restart(download, attempt, revision, manifest_id, source, intent)
        .map_err(|_| StoreError::Corrupt)
}

pub(super) fn candidates(
    db: &Connection,
    history: History,
    task: &Task,
    current: &Group,
) -> Result<Checkpoint> {
    let (source, serial) = group(db, task, current)?;
    if source.payloads != current.payloads {
        return Err(StoreError::StalePlan);
    }
    if task.rechecking() {
        restart::check_payloads(db, task.execution().id)?;
    }
    record::exact(db, history, task.download(), &source, serial)
}

pub(super) fn group(
    db: &Connection,
    task: &Task,
    current: &Group,
) -> Result<(Group, CheckpointSerial)> {
    let (source, serial) = read(db, task, current.choice.manifest_id())?;
    if source.base != current.base || source.choice.manifest() != current.choice.manifest() {
        return Err(StoreError::StalePlan);
    }
    Ok((source, serial))
}

pub(super) fn read(
    db: &Connection,
    task: &Task,
    manifest_id: ManifestId,
) -> Result<(Group, CheckpointSerial)> {
    let owner = task.execution();
    let (origin, generation, epoch, number, writer, version, serial): (
        u64, u64, u64, u64, u64, u64, u64,
    ) = db
        .query_row(
            "SELECT s.source,x.generation,x.instance_epoch,b.attempt,b.binding_id,
                    s.selection_version,s.serial
               FROM restarts r JOIN restart_sources s USING(execution_id)
               JOIN executions x ON x.execution_id=s.source
               JOIN content_layouts l ON l.execution_id=x.execution_id AND l.manifest_id=r.manifest_id
               JOIN bindings b ON b.execution_id=x.execution_id AND b.binding_id=l.binding_id
              WHERE r.execution_id=?1 AND x.task_id=?2 AND x.instance_id=?3
                AND x.generation<?4 AND x.instance_epoch<?5 AND x.active=0 AND b.active=0",
            [
                owner.id.get(),
                owner.task.get(),
                owner.session.instance.get(),
                owner.generation.get(),
                owner.session.epoch.get(),
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .optional()?
        .ok_or(StoreError::StalePlan)?;
    let execution = Execution {
        task: owner.task,
        id: ExecutionId::new(origin).ok_or(StoreError::Corrupt)?,
        generation: Generation::new(generation).ok_or(StoreError::Corrupt)?,
        session: Session {
            instance: owner.session.instance,
            epoch: InstanceEpoch::new(epoch).ok_or(StoreError::Corrupt)?,
        },
    };
    let binding = Binding {
        attempt: CreateAttempt {
            execution,
            number: Attempt::new(number).ok_or(StoreError::Corrupt)?,
        },
        id: BindingId::new(writer).ok_or(StoreError::Corrupt)?,
    };
    let key = SelectionKey {
        manifest_id,
        selection_version: SelectionVersion::new(version).ok_or(StoreError::Corrupt)?,
    };
    let source = scope::read(db, binding, key)?;
    Ok((
        source,
        CheckpointSerial::new(serial).ok_or(StoreError::Corrupt)?,
    ))
}
