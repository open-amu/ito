//! Schedule investigations independently of each worker's one-use lease.

mod eligibility;
mod lease;

pub(crate) use eligibility::pending_inventory;
pub use lease::InventoryTicket;
pub(crate) use lease::{lease_inventory, suspend_inventory};

use ito_domain::CreateAttempt;
use ito_ports::store::{CommitPlan, Write};
use rusqlite::{Connection, params};

use super::{number, one, required};
use crate::{Result, StoreError};

pub(super) fn register(db: &Connection, plan: &CommitPlan) -> Result<()> {
    let next = plan.next();
    let execution = number(next.execution().id.get())?;
    let revision = number(next.revision().get())?;
    // Other pending lookups must remain claimable when the revision advances,
    // even if their delivery predates the currently active create.
    db.execute(
        "UPDATE inventories SET revision=?2, claimed=0
         WHERE execution_id=?1 AND status='pending' AND revision < ?2",
        [execution, revision],
    )?;
    // A timeout invalidates any lookup started while the call was in flight.
    // Removal alone never wakes a suspended lookup.
    let wake = matches!(
        plan.write(),
        Write::Reconcile(_) | Write::Quarantine { .. } | Write::HistoricalWriter(..)
    );
    for key in plan.reconciliation_keys() {
        required(db.execute(
            "INSERT INTO inventories (execution_id, attempt, status, revision)
         VALUES (?1, ?2, 'pending', ?3)
         ON CONFLICT(execution_id, attempt) DO UPDATE SET
             status=CASE WHEN ?4 THEN 'pending' ELSE status END,
             revision=CASE WHEN ?4 OR status='pending' THEN excluded.revision ELSE revision END,
             deferred_at=CASE WHEN ?4 THEN 0 ELSE deferred_at END,
             claimed=0",
            params![execution, number(key.number.get())?, revision, wake],
        )?)?;
    }
    if db
        .prepare_cached(
            "SELECT 1 FROM inventories WHERE execution_id=?1 AND status='pending' AND revision<>?2",
        )?
        .exists([execution, revision])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn recover_inventory(db: &Connection) -> Result<()> {
    db.execute("UPDATE inventories SET claimed=0 WHERE claimed=1", [])?;
    if db
        .prepare("SELECT 1 FROM inventories WHERE claimed=1")?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn resume_inventory(db: &Connection, attempt: CreateAttempt) -> Result<()> {
    let owner = attempt.execution;
    one(db.execute(
        "UPDATE inventories SET status='pending', revision=t.revision, deferred_at=0
         FROM executions x JOIN tasks t USING(task_id)
         WHERE inventories.execution_id=?1 AND attempt=?2 AND claimed=0
           AND (status='suspended' OR (status='pending' AND deferred_at>0))
           AND x.execution_id=?1 AND x.active=1 AND x.task_id=?3
           AND x.generation=?4 AND x.instance_id=?5 AND x.instance_epoch=?6",
        params![
            number(owner.id.get())?,
            number(attempt.number.get())?,
            number(owner.task.get())?,
            number(owner.generation.get())?,
            number(owner.session.instance.get())?,
            number(owner.session.epoch.get())?
        ],
    )?)
}
