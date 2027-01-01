//! Reserve and append an ordered event in the same transaction as its projection.

use std::num::NonZeroU64;

use ito_domain::{Desired, SelectionStatus};
use ito_ports::{
    store::{CommitPlan, Write},
    watch::Projection,
};
use rusqlite::{Connection, params};

use crate::{Result, StoreError};

pub(super) fn reserve(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "UPDATE event_cursor SET high_water=high_water+1 WHERE singleton=1 RETURNING high_water",
        [],
        |row| row.get(0),
    )?)
}

// Append last so event failure aborts even receipt, claim and outbox changes.
pub(super) fn append(db: &Connection, plan: &CommitPlan, seq: i64) -> Result<()> {
    let sequence = NonZeroU64::new(u64::try_from(seq)?).ok_or(StoreError::Corrupt)?;
    let projection = Projection::from_task(plan.next(), sequence);
    let kind = match plan.write() {
        Write::Create(..) => "create",
        Write::ConfigureTask(_, ito_ports::acceptance::TaskSetting::Sharing(_)) => {
            "configure_sharing"
        }
        Write::ConfigureTask(..) => "configure_task",
        Write::Recheck(_) => "recheck",
        Write::FinishRecheck => "rechecked",
        Write::ReplaceMissing => "replace_missing",
        Write::Pause(_) => "pause",
        Write::Resume(_) => "resume",
        Write::Select(..) => "select",
        Write::SelectionConfirmed(..) => "selection_confirmed",
        Write::SelectionRejected(..) => "selection_rejected",
        Write::Remove(..) => "remove",
        Write::Dispatch(_) => "dispatch",
        Write::Reconcile(_) => "uncertain",
        Write::Bind(_) => "bound",
        Write::Reject(_) => "rejected",
        Write::NotApplied(_) => "not_applied",
        Write::Quarantine { .. } => "quarantine",
        Write::HistoricalWriter(..) => "historical_writer",
        Write::Checkpoint(_) | Write::InvalidateCompletion(_) => "checkpoint",
        Write::Sharing(_, directive) => match directive {
            ito_ports::sharing::SharingDirective::Configure(_) => "sharing_configured",
            ito_ports::sharing::SharingDirective::Authorize(_, action) => {
                if action.enabled() {
                    "sharing_enable"
                } else {
                    "sharing_disable"
                }
            }
        },
        Write::Restart(..) => "restart",
        Write::Retire(_) => "retire",
        Write::RestoreHold => "restore_hold",
        Write::RestoreVerified => "restore_verified",
        Write::ObservedPause(_, true) => "paused",
        Write::ObservedPause(_, false) => "resumed",
        Write::Release => "released",
    };
    let desired = match projection.desired {
        Desired::Run => "run",
        Desired::Paused => "paused",
        Desired::Removed => "removed",
    };
    let creation = crate::watch::encode_stage(projection.creation);
    let (selection, status) = match projection.selection {
        Some(SelectionStatus::Pending(key)) => (Some(key), Some("pending")),
        Some(SelectionStatus::Confirmed(key)) => (Some(key), Some("confirmed")),
        None => (None, None),
    };
    let rejected = if let Write::SelectionRejected(_, key, _) = plan.write() {
        Some(key.selection_version.get())
    } else {
        None
    };
    let progress = projection
        .progress
        .map(crate::projection::completion::encode)
        .transpose()?;
    let setting_digest = matches!(plan.write(), Write::ConfigureTask(..))
        .then(|| crate::watch::setting_digest(&projection))
        .transpose()?;
    let inserted = db.execute(
        "INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,
                            paused,released,manifest_id,selection_version,selection_status,
                            latest_selection_version,rejected_version,completion,verified_bytes,wanted_bytes,recheck_requested,setting_digest)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
        params![
            seq,
            projection.task.get(),
            projection.revision.get(),
            projection.control_version.get(),
            kind,
            desired,
            creation,
            projection.frozen,
            projection.paused,
            projection.released,
            projection.latest_selection.map(|key| key.manifest_id.get()),
            selection.map(|key| key.selection_version.get()),
            status,
            projection
                .latest_selection
                .map(|key| key.selection_version.get()),
            rejected,
            progress.map(|(label, ..)| label),
            progress.map(|(_, verified, _)| verified),
            progress.map(|(_, _, wanted)| wanted),
            projection.recheck_requested,
            setting_digest,
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
