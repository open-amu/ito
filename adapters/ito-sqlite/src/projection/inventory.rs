//! An inventory lease authorizes a single conditional disposition, never a
//! driver call. Expired leases cannot suppress a fresh observation.

use ito_domain::CreateAttempt;
use ito_ports::store::{CommitPlan, Write};
use rusqlite::{Connection, OptionalExtension, params};

use super::{number, one, required};
use crate::{Result, StoreError};

/// Claim on one read-only lookup in a particular profile and storage epoch.
/// Discard it if the projection changes or the writer restarts.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct InventoryTicket {
    attempt: CreateAttempt,
    revision: u64,
    lease: u64,
    profile: i64,
    epoch: i64,
}

impl InventoryTicket {
    /// Delivery whose writers are being investigated.
    pub fn attempt(self) -> CreateAttempt {
        self.attempt
    }

    /// Task revision on which this lookup was based.
    pub fn revision(self) -> u64 {
        self.revision
    }

    /// Monotonic claim number within this delivery.
    pub fn lease(self) -> u64 {
        self.lease
    }
}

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
        Write::Reconcile(_) | Write::Quarantine(_) | Write::HistoricalWriter(..)
    );
    for key in plan.reconciliation_keys() {
        required(db.execute(
            "INSERT INTO inventories (execution_id, attempt, status, revision)
         VALUES (?1, ?2, 'pending', ?3)
         ON CONFLICT(execution_id, attempt) DO UPDATE SET
             status=CASE WHEN ?4 THEN 'pending' ELSE status END,
             revision=CASE WHEN ?4 OR status='pending' THEN excluded.revision ELSE revision END,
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

pub(crate) fn lease_inventory(
    db: &Connection,
    attempt: CreateAttempt,
) -> Result<Option<InventoryTicket>> {
    let execution = attempt.execution;
    // An absence observed during dispatch cannot rule out that call's writer.
    // Other deliveries of the same execution may still be investigated.
    Ok(db
        .query_row(
            "UPDATE inventories SET claimed=1, lease=lease+1
         WHERE execution_id=?1 AND attempt=?2 AND status='pending' AND claimed=0
           AND revision=(SELECT t.revision FROM executions x JOIN tasks t USING(task_id)
             JOIN outbox o ON o.execution_id=x.execution_id AND o.kind='create'
             WHERE x.execution_id=?1 AND x.active=1 AND x.task_id=?3
               AND x.generation=?4 AND x.instance_id=?5 AND x.instance_epoch=?6
               AND (o.state<>'dispatching' OR o.last_attempt<>?2))
         RETURNING revision, lease, (SELECT profile_id FROM store_meta WHERE singleton=1),
                   (SELECT store_epoch FROM store_meta WHERE singleton=1)",
            params![
                number(execution.id.get())?,
                number(attempt.number.get())?,
                number(execution.task.get())?,
                number(execution.generation.get())?,
                number(execution.session.instance.get())?,
                number(execution.session.epoch.get())?
            ],
            |row| {
                Ok(InventoryTicket {
                    attempt,
                    revision: row.get(0)?,
                    lease: row.get(1)?,
                    profile: row.get(2)?,
                    epoch: row.get(3)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn suspend_inventory(db: &Connection, ticket: InventoryTicket) -> Result<()> {
    let execution = number(ticket.attempt.execution.id.get())?;
    let attempt = number(ticket.attempt.number.get())?;
    let lease = number(ticket.lease)?;
    one(db.execute(
        "UPDATE inventories SET status='suspended', claimed=0
         WHERE execution_id=?1 AND attempt=?2 AND revision=?3
           AND status='pending' AND claimed=1 AND lease=?4
           AND EXISTS (SELECT 1 FROM store_meta WHERE profile_id=?5 AND store_epoch=?6)
           AND EXISTS (SELECT 1 FROM executions x JOIN tasks t USING(task_id)
                       WHERE x.execution_id=?1 AND x.active=1 AND t.revision=?3)",
        params![
            execution,
            attempt,
            number(ticket.revision)?,
            lease,
            ticket.profile,
            ticket.epoch
        ],
    )?)?;
    required(db.execute(
        "INSERT INTO evidence (execution_id, attempt, source, source_id, kind)
         VALUES (?1, ?2, 'inventory', ?3, 'no_progress')",
        [execution, attempt, lease],
    )?)
}

pub(crate) fn resume_inventory(db: &Connection, attempt: CreateAttempt) -> Result<()> {
    let owner = attempt.execution;
    one(db.execute(
        "UPDATE inventories SET status='pending', revision=t.revision
         FROM executions x JOIN tasks t USING(task_id)
         WHERE inventories.execution_id=?1 AND attempt=?2 AND status='suspended'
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
