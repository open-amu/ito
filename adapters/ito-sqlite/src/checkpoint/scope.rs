//! Verify the live task before resolving any historical selection. Older
//! groups may establish accounting continuity but confer no file rights.

use super::{Group, origin, record, restart};
use crate::{Result, StoreError, authority, control, files, projection, recovery, selection};
use ito_domain::{
    Binding, CheckpointSerial, CreateAttempt, Creation, Desired, SelectionKey, SelectionStatus,
    Task,
};
use ito_ports::{
    checkpoint::{Checkpoint, GroupSize},
    store::{Claim, History},
};
use rusqlite::{Connection, OptionalExtension};

// Before the first binding, the predecessor owns the only immutable layout.
// Do not fetch the layout or decode any bitmap during admission.
pub(super) fn size(db: &Connection, history: History, task: &Task) -> Result<GroupSize> {
    authority::check_history(db, history)?;
    let owner = task.execution();
    let (target_count, length) = db
        .query_row(
            "SELECT m.file_count, length(l.layout)
           FROM executions x JOIN file_manifests m USING(execution_id)
           LEFT JOIN restarts r USING(execution_id)
           JOIN content_layouts l ON l.execution_id=coalesce(r.origin,x.execution_id)
          WHERE x.execution_id=?1 AND x.task_id=?2 AND x.active=1",
            [owner.id.get(), owner.task.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::StalePlan)?;
    Ok(GroupSize {
        target_count,
        slot_count: selection::slot_count(length)?,
    })
}

fn verify(db: &Connection, history: History, task: &Task) -> Result<()> {
    authority::check_history(db, history)?;
    if projection::task(db, task.execution().task)?.as_ref() != Some(task)
        || !recovery::can_dispatch(db)?
        || projection::claim(db, task.download().output)? != Claim::held_by(task)
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

/// A negative delivery proof permits another grant under pause. No new
/// binding exists yet. Return the original group only after comparing all
/// its physical identities to the claims already held by this execution.
pub(super) fn waiting(
    db: &Connection,
    history: History,
    task: &Task,
) -> Result<(Group, Checkpoint)> {
    let (source, serial) = waiting_group(db, history, task)?;
    let snapshot = record::exact(db, history, task.download(), &source, serial)?;
    Ok((source, snapshot))
}

pub(super) fn waiting_group(
    db: &Connection,
    history: History,
    task: &Task,
) -> Result<(Group, CheckpointSerial)> {
    verify(db, history, task)?;
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        return Err(StoreError::StalePlan);
    };
    if !task.rechecking()
        || task.creation() != Creation::Ready
        || task.desired() != Desired::Paused
        || task.is_frozen()
    {
        return Err(StoreError::StalePlan);
    }
    let (source, serial) = origin::read(db, task, key.manifest_id)?;
    let execution = task.execution().id;
    files::check_held(db, execution, &source.base)?;
    restart::check_payloads(db, execution)?;
    Ok((source, serial))
}

pub(super) fn current(db: &Connection, history: History, task: &Task) -> Result<Group> {
    verify(db, history, task)?;
    let owner = task.execution();
    let (Creation::Bound(number, id), Some(SelectionStatus::Confirmed(key))) =
        (task.creation(), task.selection())
    else {
        return Err(StoreError::StalePlan);
    };
    let binding = Binding {
        attempt: CreateAttempt {
            execution: owner,
            number,
        },
        id,
    };
    if task.check_capture(binding, key, false).is_err()
        || control::pending(db, history, binding)?.is_some()
        || !db
            .prepare_cached(
                "SELECT 1 FROM bindings WHERE execution_id=?1 AND binding_id=?2 AND active=1",
            )?
            .exists([owner.id.get(), id.get()])?
    {
        return Err(StoreError::StalePlan);
    }
    read(db, binding, key)
}

pub(super) fn read(db: &Connection, binding: Binding, key: SelectionKey) -> Result<Group> {
    let (choice, base, payloads) = selection::files(db, binding, key)?;
    Ok(Group {
        binding,
        choice,
        base,
        payloads,
    })
}
