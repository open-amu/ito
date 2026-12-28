//! A valid digest for one slot does not prove that its recorded completion
//! describes that bitmap. Older fallback slots have no such record.

use super::{Group, read};
use crate::{Result, StoreError};
use ito_domain::{CheckpointSerial, Task};
use ito_ports::{checkpoint::Checkpoint, store::History};
use rusqlite::Connection;

pub(in crate::checkpoint) fn exact(
    db: &Connection,
    history: History,
    task: &Task,
    group: &Group,
    serial: CheckpointSerial,
) -> Result<Checkpoint> {
    let snapshot = read(db, history, task.download(), group, serial)?;
    check_completion(task, &snapshot)?;
    Ok(snapshot)
}

pub(in crate::checkpoint) fn check_completion(task: &Task, snapshot: &Checkpoint) -> Result<()> {
    let Some((completion, selection)) = task.recorded_completion() else {
        return Ok(());
    };
    if selection.is_some_and(|version| version != snapshot.selection().selection_version())
        || snapshot.completion().map_err(|_| StoreError::Corrupt)? != completion
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
