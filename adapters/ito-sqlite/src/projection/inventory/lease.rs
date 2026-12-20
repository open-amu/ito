//! An inventory lease authorizes a single conditional disposition, never a
//! driver call. Expired leases cannot suppress a fresh observation.

use ito_domain::CreateAttempt;
use ito_ports::store::{CommitPlan, Write};
use rusqlite::{Connection, OptionalExtension, params};

use crate::projection::{number, one, required};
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

    /// Failed persistence yields this claim without retiring the lookup.
    pub(crate) fn relinquish(self, db: &Connection) -> Result<()> {
        self.unclaim(db, "pending")
    }

    fn unclaim(self, db: &Connection, status: &str) -> Result<()> {
        let owner = self.attempt.execution;
        one(db.execute(
            "UPDATE inventories SET status=?7, claimed=0
             WHERE execution_id=?1 AND attempt=?2 AND revision=?3 AND lease=?4
               AND status='pending' AND claimed=1
               AND EXISTS (SELECT 1 FROM store_meta WHERE profile_id=?5 AND store_epoch=?6)
               AND EXISTS (SELECT 1 FROM executions x JOIN tasks t USING(task_id)
                           WHERE x.execution_id=?1 AND x.active=1 AND t.revision=?3
                             AND x.task_id=?8 AND x.generation=?9
                             AND x.instance_id=?10 AND x.instance_epoch=?11)",
            params![
                owner.id.get(),
                self.attempt.number.get(),
                self.revision,
                self.lease,
                self.profile,
                self.epoch,
                status,
                owner.task.get(),
                owner.generation.get(),
                owner.session.instance.get(),
                owner.session.epoch.get()
            ],
        )?)
    }

    /// The inventory was performed outside SQLite. A competing update or
    /// restart may have reissued this work while the lookup was running.
    pub(crate) fn validate(self, db: &Connection, plan: &CommitPlan) -> Result<()> {
        let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
        let attempt = match plan.write() {
            Write::HistoricalWriter(binding, _) => binding.attempt,
            Write::Bind(_) | Write::NotApplied(_) | Write::Reject(_) | Write::Quarantine(_) => {
                CreateAttempt {
                    execution: task.execution(),
                    number: task.last_attempt().ok_or(StoreError::InvalidPlan)?,
                }
            }
            _ => return Err(StoreError::InvalidPlan),
        };
        if attempt != self.attempt
            || task.revision().get() != self.revision
            || !db
                .prepare_cached(
                    "SELECT 1 FROM inventories WHERE execution_id=?1 AND attempt=?2
                 AND revision=?3 AND lease=?4 AND claimed=1 AND status='pending'
                 AND EXISTS (SELECT 1 FROM store_meta WHERE profile_id=?5 AND store_epoch=?6)",
                )?
                .exists(params![
                    attempt.execution.id.get(),
                    attempt.number.get(),
                    self.revision,
                    self.lease,
                    self.profile,
                    self.epoch
                ])?
        {
            return Err(StoreError::StalePlan);
        }
        Ok(())
    }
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
    ticket.unclaim(db, "suspended")?;
    required(db.execute(
        "INSERT INTO evidence (execution_id, attempt, source, source_id, kind)
         VALUES (?1, ?2, 'inventory', ?3, 'no_progress')",
        [
            ticket.attempt.execution.id.get(),
            ticket.attempt.number.get(),
            ticket.lease,
        ],
    )?)
}
