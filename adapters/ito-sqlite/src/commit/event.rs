//! Reserve and append an ordered event in the same transaction as its projection.

use ito_domain::{Creation, Desired};
use ito_ports::store::{CommitPlan, Write};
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
    let task = plan.next();
    let kind = match plan.write() {
        Write::Create(_) => "create",
        Write::Pause(_) => "pause",
        Write::Resume(_) => "resume",
        Write::Remove(..) => "remove",
        Write::Dispatch(_) => "dispatch",
        Write::Reconcile(_) => "uncertain",
        Write::Bind(_) => "bound",
        Write::Reject(_) => "rejected",
        Write::NotApplied(_) => "not_applied",
        Write::Quarantine { .. } => "quarantine",
        Write::HistoricalWriter(..) => "historical_writer",
        Write::RestoreHold => "restore_hold",
        Write::RestoreVerified => "restore_verified",
        Write::ObservedPause(_, true) => "paused",
        Write::ObservedPause(_, false) => "resumed",
        Write::Release => "released",
    };
    let desired = match task.desired() {
        Desired::Run => "run",
        Desired::Paused => "paused",
        Desired::Removed => "removed",
    };
    let creation = match task.creation() {
        Creation::Ready => "ready",
        Creation::Dispatching(_) => "dispatching",
        Creation::Uncertain(_) => "uncertain",
        Creation::Bound(..) => "bound",
        Creation::Rejected(..) => "rejected",
        Creation::Superseded => "superseded",
        Creation::Quarantined { .. } => "quarantined",
    };
    let inserted = db.execute(
        "INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,released)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            seq,
            task.execution().task.get(),
            task.revision().get(),
            task.control_version().get(),
            kind,
            desired,
            creation,
            task.is_frozen(),
            task.writers().all_paused(),
            task.is_released()
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
