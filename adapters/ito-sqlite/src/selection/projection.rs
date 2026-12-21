//! Rebuild from the current head without scanning selections or prunable
//! events. Commands and backend confirmations contribute different revisions.

use crate::{Result, StoreError};
use ito_domain::{
    BindingId, ControlVersion, Desired, ManifestId, SelectionKey, SelectionStatus,
    SelectionVersion, Task,
};
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn rebuild(
    db: &Connection,
    task: Task,
    dispatched: ControlVersion,
    verified_cycles: u64,
    pauses: u64,
    resumes: u64,
) -> Result<Task> {
    let owner = task.execution();
    let choices = task
        .control_version()
        .get()
        .checked_sub(dispatched.get())
        .and_then(|n| n.checked_sub(pauses))
        .and_then(|n| n.checked_sub(resumes))
        .and_then(|n| n.checked_sub(u64::from(task.desired() == Desired::Removed)))
        .ok_or(StoreError::Corrupt)?;
    let row = db
        .prepare_cached(
            "SELECT manifest_id,binding_id,selection_version,confirmations,confirmed
        FROM selection_heads JOIN content_layouts USING(execution_id)
        WHERE execution_id=?1",
        )?
        .query_row([owner.id.get()], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get::<_, bool>(4)?,
            ))
        })
        .optional()?;
    let Some((manifest, writer, version, count, confirmed)) = row else {
        return if choices == 0 {
            Ok(task)
        } else {
            Err(StoreError::Corrupt)
        };
    };
    let binding_id = BindingId::new(writer).ok_or(StoreError::Corrupt)?;
    if version != choices
        || !task
            .writers()
            .bindings()
            .any(|b| b.id == binding_id && Some(b.attempt.number) == task.last_attempt())
    {
        return Err(StoreError::Corrupt);
    }
    let key = SelectionKey {
        manifest_id: ManifestId::new(manifest).ok_or(StoreError::Corrupt)?,
        selection_version: SelectionVersion::new(version).ok_or(StoreError::Corrupt)?,
    };
    let status = if confirmed {
        SelectionStatus::Confirmed(key)
    } else {
        SelectionStatus::Pending(key)
    };
    task.rebuild_selection(status, count, verified_cycles)
        .map_err(|_| StoreError::Corrupt)
}

pub(crate) fn invalidate(db: &Connection, task: &Task) -> Result<()> {
    if let Some(SelectionStatus::Confirmed(key)) = task.selection()
        && db.execute(
            "UPDATE selection_heads SET confirmed=0
            WHERE execution_id=?1 AND selection_version=?2 AND confirmed=1",
            [task.execution().id.get(), key.selection_version.get()],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn confirm(db: &Connection, task: &Task, key: SelectionKey) -> Result<()> {
    if task.selection() != Some(SelectionStatus::Pending(key))
        || db.execute(
            "UPDATE selection_heads SET confirmed=1,confirmations=confirmations+1
            WHERE execution_id=?1 AND selection_version=?2 AND confirmed=0",
            [task.execution().id.get(), key.selection_version.get()],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
