//! Narrow entry points for host transactions. No general observation
//! endpoint may accept arbitrary plans carrying these effects.

use ito_domain::{Binding, Creation, Task};
use ito_ports::files::Manifest;
use ito_ports::store::{CommitPlan, SelectionRejection, WriteAuthority};
use rusqlite::Connection;

use super::CheckedWrite;
use crate::{Result, StoreError, control, files, recovery};

/// Backup activation places a hold on each inherited execution.
pub(crate) fn restore_hold(db: &Connection, task: &Task) -> Result<()> {
    let Some(plan) = CommitPlan::restore_hold(task).map_err(|_| StoreError::OutOfRange)? else {
        return Ok(());
    };
    CheckedWrite::new(&plan, WriteAuthority::BackupActivation)?.record(db)
}

/// The profile survey has verified every writer in the same transaction.
pub(crate) fn restore_verified(db: &Connection, task: &Task, paused: &[Binding]) -> Result<()> {
    let plan = CommitPlan::restore_verified(task, paused).map_err(|_| StoreError::Corrupt)?;
    CheckedWrite::new(&plan, WriteAuthority::RestoreSurvey)?.record(db)
}

/// The control reply has been matched to the pending action for this binding.
pub(crate) fn control_reply(
    db: &Connection,
    task: &Task,
    binding: Binding,
    paused: bool,
) -> Result<()> {
    let plan =
        CommitPlan::observed_pause(task, binding, paused).map_err(|_| StoreError::Corrupt)?;
    CheckedWrite::new(&plan, WriteAuthority::ControlReply)?.record(db)
}

/// Only a full readback for the action stored by the same control transaction
/// can advance the selection. Duplicates and retired choices never reopen it.
pub(crate) fn selection_reply(
    db: &Connection,
    task: &Task,
    binding: Binding,
    confirmed: &ito_domain::ConfirmedSelection<'_>,
) -> Result<()> {
    if let Some(plan) = CommitPlan::selection_confirmed(task, binding, confirmed)
        .map_err(|_| StoreError::Corrupt)?
    {
        CheckedWrite::new(&plan, WriteAuthority::ControlReply)?.record(db)?;
    }
    Ok(())
}

/// Consume a negative reply only after the delivery has been matched.
/// No rejection can undo a later intent, new history or different version.
pub(crate) fn selection_not_applied(
    db: &Connection,
    task: &Task,
    binding: Binding,
    key: ito_domain::SelectionKey,
    reason: SelectionRejection,
) -> Result<()> {
    if let Some(plan) = CommitPlan::selection_rejected(task, binding, key, reason)
        .map_err(|_| StoreError::Corrupt)?
    {
        CheckedWrite::new(&plan, WriteAuthority::ControlReply)?.record(db)?;
    }
    Ok(())
}

/// A pin failure belongs only to a still-eligible proposal with no sender.
pub(crate) fn selection_unpinned(
    db: &Connection,
    binding: Binding,
    key: ito_domain::SelectionKey,
) -> Result<()> {
    let task = crate::projection::task(db, binding.attempt.execution.task)?
        .ok_or(StoreError::StalePlan)?;
    let plan = CommitPlan::selection_rejected(&task, binding, key, SelectionRejection::PinFailed)
        .map_err(|_| StoreError::Corrupt)?
        .ok_or(StoreError::StalePlan)?;
    CheckedWrite::new(&plan, WriteAuthority::SelectionPreparation)?.record(db)
}

/// Verify all stop obligations and delete only this execution's claim.
pub(crate) fn release(db: &Connection, plan: &CommitPlan) -> Result<bool> {
    release_with_files(db, plan, None)
}

pub(crate) fn release_with_files(
    db: &Connection,
    plan: &CommitPlan,
    manifest: Option<&Manifest>,
) -> Result<bool> {
    let write = CheckedWrite::new(plan, WriteAuthority::Release)?;
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    let execution = task.execution().id;
    match manifest {
        Some(group) => files::check_held(db, execution, group)?,
        None if files::managed(db, execution)? => return Ok(false),
        None => {}
    }
    // An empty set of bindings would pass drained even when a create
    // has no reply. Only the witnessed transaction may settle that plan.
    if matches!(task.creation(), Creation::Uncertain(_))
        || !recovery::can_dispatch(db)?
        || !control::drained(db, task)?
    {
        return Ok(false);
    }
    finish_release(db, write, task)
}

/// Only the exit transaction can retire a binding without a full stop report.
/// Do not turn this into a general exception for a missing adapter.
pub(crate) fn release_retired(db: &Connection, plan: &CommitPlan) -> Result<bool> {
    let write = CheckedWrite::new(plan, WriteAuthority::Release)?;
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    if !db
        .prepare_cached(
            "SELECT 1 FROM session_exits s JOIN bindings b USING(execution_id,binding_id)
          WHERE s.execution_id=?1 AND s.purpose='release' AND b.active=0
          UNION ALL
          SELECT 1 FROM create_exit_history
          WHERE execution_id=?1 AND purpose='release' AND status='cancelled' AND claimed=0",
        )?
        .exists([task.execution().id.get()])?
    {
        return Err(StoreError::InvalidPlan);
    }
    finish_release(db, write, task)
}

fn finish_release(db: &Connection, write: CheckedWrite<'_>, task: &Task) -> Result<bool> {
    let execution = task.execution().id;
    crate::selection::check_claims(db, execution)?;
    write.record(db)?;
    let owner = task.execution();
    crate::sources::retire(db, owner.task)?;
    if files::managed(db, execution)? {
        crate::sources::metainfo::retire(db, owner.task)?;
    }
    if db.execute(
        "DELETE FROM claims WHERE execution_id=?1 AND task_id=?2 AND output_id=?3",
        [
            owner.id.get(),
            owner.task.get(),
            task.download().output.get(),
        ],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(true)
}

/// Only the checkpoint adapter checks the flushed group and its sealed serial.
pub(crate) fn checkpoint(db: &Connection, plan: &CommitPlan) -> Result<()> {
    CheckedWrite::new(plan, WriteAuthority::Checkpoint)?.record(db)
}

/// A policy change or upload setting and its issuing serial are inseparable.
pub(crate) fn sharing(db: &Connection, plan: &CommitPlan) -> Result<()> {
    CheckedWrite::new(plan, WriteAuthority::Sharing)?.record(db)
}

/// The store already holds a fresh write lease and the original payload pins.
pub(crate) fn restart(db: &Connection, plan: &CommitPlan) -> Result<()> {
    CheckedWrite::new(plan, WriteAuthority::Restart)?.record(db)
}

/// The caller matched the closure evidence and still holds the drain lease.
pub(crate) fn retire(db: &Connection, plan: &CommitPlan) -> Result<()> {
    CheckedWrite::new(plan, WriteAuthority::Retirement)?.record(db)
}
