//! Only the latest seal has a completion record. Handoffs invalidate the
//! writer-local version, while an event keeps just the effective result.

use crate::{Result, StoreError};
use ito_domain::{CheckpointSerial, Completion, SelectionVersion, Task};
use rusqlite::{Connection, Row, params, types::ValueRef};

pub(crate) fn encode(completion: Completion) -> &'static str {
    match completion {
        Completion::Incomplete => "incomplete",
        Completion::WantedOnly => "wanted_only",
        Completion::AllVerified => "all_verified",
    }
}

pub(crate) fn decode(row: &Row<'_>) -> Result<Option<Completion>> {
    match row.get_ref("completion")? {
        ValueRef::Text(b"incomplete") => Ok(Some(Completion::Incomplete)),
        ValueRef::Text(b"wanted_only") => Ok(Some(Completion::WantedOnly)),
        ValueRef::Text(b"all_verified") => Ok(Some(Completion::AllVerified)),
        ValueRef::Null => Ok(None),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn rebuild(row: &Row<'_>, task: Task) -> Result<Task> {
    // Earlier formats must still pass their own preflight before migration.
    if row.as_ref().column_index("completion").is_err() {
        return Ok(task);
    }
    let selection = row
        .get::<_, Option<i64>>("completion_version")?
        .map(|value| super::decode(value, SelectionVersion::new))
        .transpose()?;
    match decode(row)? {
        Some(completion) => task
            .rebuild_completion(completion, selection)
            .map_err(|_| StoreError::Corrupt),
        None if selection.is_none() => Ok(task),
        None => Err(StoreError::Corrupt),
    }
}

pub(super) fn persist(db: &Connection, previous: &Task, next: &Task) -> Result<()> {
    let record = next.recorded_completion();
    if previous.checkpoint_serial() == next.checkpoint_serial()
        && previous.recorded_completion() == record
    {
        return Ok(());
    }
    // A retirement consumes the original serial for its meter. Change
    // all three fields together only once that edge has been inserted.
    super::required(db.execute(
        "UPDATE tasks SET checkpoint_serial=?1,completion=?2,completion_version=?3
         WHERE task_id=?4 AND checkpoint_serial IS ?5 AND (?1 IS NULL OR ?1=coalesce(checkpoint_serial,0)+1)",
        params![
            next.checkpoint_serial().map(CheckpointSerial::get),
            record.map(|(value, _)| encode(value)),
            record.and_then(|(_, selection)| selection.map(SelectionVersion::get)),
            next.execution().task.get(),
            previous.checkpoint_serial().map(CheckpointSerial::get),
        ],
    )?)
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    // Do not read every picker at startup. Validate the binding to the
    // named seal here and compare the result whenever that slot is decoded.
    if db
        .prepare(
            "SELECT 1 FROM invalid_completions UNION ALL SELECT 1 FROM conflicting_completions",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
