//! Database side of the delivery worker. No connection crosses the driver boundary.

use ito_domain::{Attempt, CreateAttempt, NonExecutionProof, Task, TaskId};
use ito_ports::{
    delivery::{CreateEvidence, DeliverySnapshot, DeliveryStore},
    store::{CommitPlan, History, StoreFailure, Write, WriteAuthority},
};
use rusqlite::{Connection, params};

use crate::{InventoryTicket, SqliteStore, authority, commit, projection, recovery};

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

// Recheck the same task, ownership and recovery facts inside the writer
// transaction without re-entering the store or opening another reader.
pub(crate) fn snapshot(
    db: &Connection,
    history: History,
    task: TaskId,
) -> crate::Result<Option<DeliverySnapshot>> {
    authority::check_history(db, history)?;
    let Some(task) = projection::task(db, task)? else {
        return Ok(None);
    };
    Ok(Some(DeliverySnapshot {
        claim: projection::claim(db, task.download().output)?,
        next: next_attempt(&task, history),
        recovery_required: !recovery::can_dispatch(db)?,
        transfer: projection::settings::transfer(
            db,
            task.execution().task,
            task.control_version(),
        )?,
        sharing_due: crate::checkpoint::sharing_due(db, history, &task)?,
        displaced: crate::selection::displaced(db, &task)?,
        task,
    }))
}

impl DeliveryStore for SqliteStore {
    type Ticket = InventoryTicket;

    fn delivery_snapshot(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<Option<DeliverySnapshot>, StoreFailure> {
        self.read(|db| snapshot(db, history, task))
            .map_err(Into::into)
    }

    fn persist(
        &self,
        history: History,
        plan: CommitPlan,
        ticket: Option<InventoryTicket>,
    ) -> Result<(), StoreFailure> {
        let urgent = plan.write().authorized_by(WriteAuthority::Inventory)
            || matches!(plan.write(), Write::Reconcile(_));
        self.writer
            .submit(urgent, move |db| {
                authority::check_history(db, history)?;
                commit::transition(db, &plan, ticket)
            })
            .map_err(Into::into)
    }

    fn claim_inventory(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<InventoryTicket>, StoreFailure> {
        let clock = self.clock.clone();
        self.writer
            .submit(true, move |db| {
                authority::check_history(db, history)?;
                projection::claim_inventory(db, attempt, clock.now())
            })
            .map_err(Into::into)
    }

    fn suspend(&self, ticket: InventoryTicket) -> Result<(), StoreFailure> {
        self.suspend_inventory(ticket).map_err(Into::into)
    }

    fn defer(&self, ticket: InventoryTicket) -> Result<(), StoreFailure> {
        let clock = self.clock.clone();
        self.writer
            .submit(true, move |db| ticket.defer(db, clock.now()))
            .map_err(Into::into)
    }

    fn resume(&self, history: History, attempt: CreateAttempt) -> Result<(), StoreFailure> {
        self.resume_inventory(history, attempt).map_err(Into::into)
    }

    fn relinquish(&self, ticket: InventoryTicket) -> Result<(), StoreFailure> {
        self.writer
            .submit(true, move |db| ticket.relinquish(db))
            .map_err(Into::into)
    }

    fn pending(&self, history: History, task: TaskId) -> Result<Vec<CreateAttempt>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let Some(current) = projection::task(db, task)? else {
                return Ok(Vec::new());
            };
            projection::pending_inventory(db, current.execution(), self.clock.now())
        })
        .map_err(Into::into)
    }

    fn isolate(&self, history: History, evidence: CreateEvidence) -> Result<(), StoreFailure> {
        self.writer
            .submit(true, move |db| {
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
}
