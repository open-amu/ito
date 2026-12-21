//! Follow only the immutable restart edge. A later change of selected
//! files cannot change the identity, generation or layout of this source.

use super::{Group, scope};
use crate::{Result, StoreError};
use ito_domain::{
    Attempt, Binding, BindingId, CheckpointSerial, CreateAttempt, Execution, ExecutionId,
    Generation, InstanceEpoch, ManifestId, SelectionKey, SelectionVersion, Session, Task,
};
use rusqlite::{Connection, OptionalExtension};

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
            "SELECT r.origin,x.generation,x.instance_epoch,b.attempt,b.binding_id,
                    r.selection_version,r.serial
               FROM restarts r JOIN executions x ON x.execution_id=r.origin
               JOIN content_layouts l ON l.execution_id=x.execution_id AND l.manifest_id=r.manifest_id
               JOIN bindings b ON b.execution_id=x.execution_id AND b.binding_id=l.binding_id
              WHERE r.execution_id=?1 AND x.task_id=?2 AND x.instance_id=?3
                AND x.generation+1=?4 AND x.instance_epoch<?5 AND x.active=0 AND b.active=0",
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
