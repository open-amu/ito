//! Only the latest seal has a progress record. Handoffs invalidate the
//! writer-local version, while an event keeps just the effective result.

use crate::{Result, StoreError};
use ito_domain::{CheckpointSerial, Completion, SelectionProgress, SelectionVersion, Task};
use rusqlite::{Connection, Row, params, types::ValueRef};

pub(crate) fn encode(progress: SelectionProgress) -> Result<(&'static str, i64, i64)> {
    let label = match progress.completion() {
        Completion::Incomplete => "incomplete",
        Completion::WantedOnly => "wanted_only",
        Completion::AllVerified => "all_verified",
    };
    // Layout lengths use the entire u64 range. SQLite integers are signed.
    Ok((
        label,
        super::number(progress.verified_bytes())?,
        super::number(progress.wanted_bytes())?,
    ))
}

pub(crate) fn decode(row: &Row<'_>) -> Result<Option<SelectionProgress>> {
    let verified = row.get::<_, Option<u64>>("verified_bytes")?;
    let wanted = row.get::<_, Option<u64>>("wanted_bytes")?;
    let completion = match row.get_ref("completion")? {
        ValueRef::Text(b"incomplete") => Completion::Incomplete,
        ValueRef::Text(b"wanted_only") => Completion::WantedOnly,
        ValueRef::Text(b"all_verified") => Completion::AllVerified,
        ValueRef::Null if verified.is_none() && wanted.is_none() => return Ok(None),
        _ => return Err(StoreError::Corrupt),
    };
    SelectionProgress::new(
        completion,
        verified.ok_or(StoreError::Corrupt)?,
        wanted.ok_or(StoreError::Corrupt)?,
    )
    .map(Some)
    .map_err(|_| StoreError::Corrupt)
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
        Some(progress) => task
            .rebuild_selection_progress(progress, selection)
            .map_err(|_| StoreError::Corrupt),
        None if selection.is_none() => Ok(task),
        None => Err(StoreError::Corrupt),
    }
}

pub(super) fn persist(db: &Connection, previous: &Task, next: &Task) -> Result<()> {
    let record = next.recorded_progress();
    if previous.checkpoint_serial() == next.checkpoint_serial()
        && previous.recorded_progress() == record
    {
        return Ok(());
    }
    let progress = record.map(|(value, _)| encode(value)).transpose()?;
    // Retirement needs the original serial for its meter. Replace the
    // serial and progress together only after inserting that edge.
    super::required(db.execute(
        "UPDATE tasks SET checkpoint_serial=?1,completion=?2,completion_version=?3,
                          verified_bytes=?4,wanted_bytes=?5
         WHERE task_id=?6 AND checkpoint_serial IS ?7 AND (?1 IS NULL OR ?1=coalesce(checkpoint_serial,0)+1)",
        params![
            next.checkpoint_serial().map(CheckpointSerial::get),
            progress.map(|(label, ..)| label),
            record.and_then(|(_, selection)| selection.map(SelectionVersion::get)),
            progress.map(|(_, verified, _)| verified),
            progress.map(|(_, _, wanted)| wanted),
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

#[cfg(test)]
mod tests;
