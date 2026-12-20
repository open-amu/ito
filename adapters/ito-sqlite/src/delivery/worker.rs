//! Database side of the delivery worker. No connection crosses the driver boundary.

use ito_domain::{Attempt, CreateAttempt, NonExecutionProof, Task, TaskId};
use ito_ports::{
    delivery::{DeliverySnapshot, DeliveryStore},
    driver::CreateEvidence,
    service::History,
    store::{CommitPlan, StoreFailure, Write},
};
use rusqlite::params;

use crate::{
    InventoryTicket, SqliteStore, StoreError, authority, commit, lifecycle, projection, recovery,
};

// A restored Ready snapshot may have dispatched again in a lost history.
// Never allocate from a previous epoch's range for an inherited execution.
fn next_attempt(task: &Task, history: History) -> Option<Attempt> {
    let epoch = history.epoch.get();
    let floor = if task.execution().id.get() >> 32 == epoch {
        0
    } else {
        epoch << 32
    };
    let prior = task.last_attempt().map_or(0, Attempt::get);
    let next = prior.max(floor).checked_add(1)?;
    (next >> 32 <= epoch).then(|| Attempt::new(next)).flatten()
}

impl DeliveryStore for SqliteStore {
    type Ticket = InventoryTicket;

    fn delivery(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<Option<DeliverySnapshot>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let Some(task) = projection::task(db, task)? else {
                return Ok(None);
            };
            Ok(Some(DeliverySnapshot {
                claim: projection::claim(db, task.download().output)?,
                next: next_attempt(&task, history),
                recovery_required: !recovery::can_dispatch(db)?,
                task,
            }))
        })
        .map_err(Into::into)
    }

    fn persist(
        &self,
        history: History,
        plan: CommitPlan,
        ticket: Option<InventoryTicket>,
    ) -> Result<(), StoreFailure> {
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                commit::transition(db, &plan, ticket)
            })
            .map_err(Into::into)
    }

    fn lease(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<InventoryTicket>, StoreFailure> {
        self.lease_inventory(history, attempt).map_err(Into::into)
    }

    fn suspend(&self, ticket: InventoryTicket) -> Result<(), StoreFailure> {
        self.suspend_inventory(ticket).map_err(Into::into)
    }

    fn relinquish(&self, ticket: InventoryTicket) -> Result<(), StoreFailure> {
        self.writer
            .transact(move |db| ticket.relinquish(db))
            .map_err(Into::into)
    }

    fn pending(&self, history: History, task: TaskId) -> Result<Vec<CreateAttempt>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let Some(current) = projection::task(db, task)? else {
                return Ok(Vec::new());
            };
            let execution = current.execution();
            let mut query = db.prepare_cached(
                "SELECT i.attempt FROM inventories i JOIN outbox o USING(execution_id)
                 WHERE i.execution_id=?1 AND i.status='pending' AND i.claimed=0
                   AND o.kind='create' AND (o.state<>'dispatching' OR i.attempt<>o.last_attempt)
                 ORDER BY i.attempt",
            )?;
            let mut rows = query.query([execution.id.get()])?;
            let mut work = Vec::new();
            while let Some(row) = rows.next()? {
                let number = Attempt::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
                work.push(CreateAttempt { execution, number });
            }
            Ok(work)
        })
        .map_err(Into::into)
    }

    fn isolate(&self, history: History, evidence: CreateEvidence) -> Result<(), StoreFailure> {
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                let attempt = evidence.attempt();
                let owner = attempt.execution;
                let (kind, detail) = match evidence {
                    CreateEvidence::Bound(binding) => ("bound", binding.id.get()),
                    CreateEvidence::Rejected(rejection) => ("rejected", rejection.reason.get()),
                    CreateEvidence::NotApplied(absence) => (
                        "absent",
                        match absence.proof {
                            NonExecutionProof::CompleteInventory => 1,
                            NonExecutionProof::IdempotencyRecord => 2,
                        },
                    ),
                    CreateEvidence::OutcomeUnknown(_) => ("unknown", 0),
                };
                db.execute(
                    "INSERT INTO unmatched_creates(store_epoch,task_id,execution_id,generation,
                    instance_id,instance_epoch,attempt,kind,detail)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT DO NOTHING",
                    params![
                        history.epoch.get(),
                        owner.task.get(),
                        owner.id.get(),
                        owner.generation.get(),
                        owner.session.instance.get(),
                        owner.session.epoch.get(),
                        attempt.number.get(),
                        kind,
                        detail
                    ],
                )?;
                Ok(())
            })
            .map_err(Into::into)
    }

    fn release_claim(&self, history: History, plan: CommitPlan) -> Result<bool, StoreFailure> {
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                if plan.write() != &Write::Release {
                    return Err(StoreError::InvalidPlan);
                }
                let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
                if !recovery::can_dispatch(db)? || !lifecycle::drained(db, task)? {
                    return Ok(false);
                }
                commit::observe(db, &plan)?;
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
            })
            .map_err(Into::into)
    }
}
