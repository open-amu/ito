//! Narrow entry points for host transactions. No general observation
//! endpoint may accept arbitrary plans carrying these effects.

use ito_domain::{Binding, Task};
use ito_ports::files::Manifest;
use ito_ports::store::{CommitPlan, WriteAuthority};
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
    if !recovery::can_dispatch(db)? || !control::drained(db, task)? {
        return Ok(false);
    }
    crate::selection::check_claims(db, execution)?;
    write.record(db)?;
    let owner = task.execution();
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
