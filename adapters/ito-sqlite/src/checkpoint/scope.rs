//! Verify the live task before resolving any historical selection. Older
//! groups may establish accounting continuity but confer no file rights.

use super::{Group, origin, record, restart};
use crate::{Result, StoreError, authority, control, files, projection, recovery, selection};
use ito_domain::{
    Binding, CheckpointSerial, CreateAttempt, Creation, SelectionKey, SelectionStatus, Task,
};
use ito_ports::{
    checkpoint::{Checkpoint, GroupSize},
    control::{ActionKind, Pending},
    store::{Claim, History},
};
use rusqlite::{Connection, OptionalExtension};

// Unbound generations have no layout. Follow the exact checkpoint owner.
// Do not fetch the layout or decode any bitmap during admission.
pub(super) fn size(db: &Connection, history: History, task: &Task) -> Result<GroupSize> {
    authority::check_history(db, history)?;
    let owner = task.execution();
    let (target_count, length) = db
        .query_row(
            "SELECT m.file_count, length(l.layout)
           FROM executions x JOIN file_manifests m USING(execution_id)
           LEFT JOIN restarts r USING(execution_id)
           JOIN content_layouts l ON l.execution_id=coalesce(r.checkpoint_execution,x.execution_id)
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

pub(super) fn verify(db: &Connection, history: History, task: &Task) -> Result<()> {
    authority::check_history(db, history)?;
    if projection::task(db, task.execution().task)?.as_ref() != Some(task)
        || !recovery::can_dispatch(db)?
        || projection::claim(db, task.download().output)? != Claim::held_by(task)
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

// Pending without this exact inherited barrier is an ordinary unconfirmed
// user selection. It never qualifies for a checkpoint or another create.
pub(super) fn awaiting_inheritance(task: &Task) -> bool {
    task.rechecking() && matches!(task.selection(), Some(SelectionStatus::Pending(_)))
}

/// A replacement can exit before selection readback. Only its original
/// checkpoint and pinned files can authorize another execution. This lookup
/// cannot confirm the pending priorities or publish a new sample.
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
    if !task.rechecking() || task.is_frozen() {
        return Err(StoreError::StalePlan);
    }
    let (source, serial) = origin::read(db, task, key.manifest_id)?;
    task.check_restart_source(source.binding, source.choice.key())
        .map_err(|_| StoreError::StalePlan)?;
    if let Creation::Bound(number, binding_id) = task.creation() {
        // A pending pause or select belongs solely to the old lifetime.
        // A stop obligation or an outstanding sender cannot be discarded.
        let binding = Binding {
            attempt: CreateAttempt {
                execution: task.execution(),
                number,
            },
            id: binding_id,
        };
        active(db, binding)?;
        match control::pending(db, history, binding)? {
            None => {}
            Some(Pending::Inspect { action, .. })
                if action.history == history
                    && action.binding == binding
                    && (action.kind == ActionKind::Pause
                        || action.kind == ActionKind::Select(key)) => {}
            Some(Pending::Dispatching | Pending::Inspect { .. }) => {
                return Err(StoreError::StalePlan);
            }
        }
        let inherited = read(db, binding, key)?;
        if inherited.choice.manifest() != source.choice.manifest()
            || inherited.choice.files() != source.choice.files()
            || inherited.base != source.base
            || inherited.payloads != source.payloads
        {
            return Err(StoreError::Corrupt);
        }
    }
    let execution = task.execution().id;
    files::check_held(db, execution, &source.base)?;
    restart::check_payloads(db, execution)?;
    Ok((source, serial))
}

pub(super) fn current(db: &Connection, history: History, task: &Task) -> Result<Group> {
    confirmed(db, history, task, Purpose::Live)
}

/// Only restart may retire a sealed picker while its motion is unresolved.
/// The grant rechecks the same snapshot under a new exclusive file lease.
pub(super) fn for_restart(db: &Connection, history: History, task: &Task) -> Result<Group> {
    confirmed(db, history, task, Purpose::Restart)
}

#[derive(PartialEq, Eq)]
enum Purpose {
    Live,
    Restart,
}

fn confirmed(db: &Connection, history: History, task: &Task, purpose: Purpose) -> Result<Group> {
    verify(db, history, task)?;
    let owner = task.execution();
    let (Creation::Bound(number, binding_id), Some(SelectionStatus::Confirmed(key))) =
        (task.creation(), task.selection())
    else {
        return Err(StoreError::StalePlan);
    };
    let binding = Binding {
        attempt: CreateAttempt {
            execution: owner,
            number,
        },
        id: binding_id,
    };
    task.check_capture(binding, key, false)
        .map_err(|_| StoreError::StalePlan)?;
    active(db, binding)?;
    match control::pending(db, history, binding)? {
        None => {}
        Some(Pending::Inspect { action, offset: 0 })
            if purpose == Purpose::Restart
                && task.checkpoint_serial().is_some()
                && action.history == history
                && action.binding == binding
                && action.legacy_stop_attempt.is_none()
                && matches!(action.kind, ActionKind::Pause | ActionKind::Resume) => {}
        Some(Pending::Dispatching | Pending::Inspect { .. }) => return Err(StoreError::StalePlan),
    }
    read(db, binding, key)
}

pub(super) fn active(db: &Connection, binding: Binding) -> Result<()> {
    if !db
        .prepare_cached(
            "SELECT 1 FROM bindings WHERE execution_id=?1 AND binding_id=?2 AND active=1",
        )?
        .exists([binding.attempt.execution.id.get(), binding.id.get()])?
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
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
