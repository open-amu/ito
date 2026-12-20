//! Only the active inventory worker can retire an uncertain delivery or return its lease.

use ito_contracts::{Client, Host};
use ito_domain::{CreateAttempt, Creation, NonExecution, NonExecutionProof, Task, TaskId};
use ito_ports::{
    acceptance::EngineService,
    delivery::DeliveryStore,
    driver::CreateEvidence,
    store::{CommitPlan, StoreFailure},
};
use ito_sqlite::{InventoryTicket, StoreError};

use super::setup;

fn uncertain(host: &Host, client: Client, id: TaskId) -> (Task, CreateAttempt) {
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, id), 1);
    (
        host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt)),
        attempt,
    )
}

fn lease(host: &Host, attempt: CreateAttempt) -> InventoryTicket {
    host.store
        .lease(host.history, attempt)
        .expect("lease")
        .expect("pending")
}

#[test]
fn both_commit_entry_points_reject_absence_without_the_actual_inventory_ticket() {
    for proof in [
        NonExecutionProof::CompleteInventory,
        NonExecutionProof::IdempotencyRecord,
    ] {
        let (db, host, client, id, dispatcher) = setup();
        let (lost, attempt) = uncertain(&host, client, id);
        let plan = CommitPlan::not_applied(&lost, NonExecution { attempt, proof }).expect("plan");
        let before = db.totals();
        let ticket = lease(&host, attempt);
        assert!(matches!(
            host.store.commit_transition(host.history, plan.clone()),
            Err(StoreError::InvalidPlan)
        ));
        assert_eq!(
            host.store.persist(host.history, plan.clone(), None),
            Err(StoreFailure::InvalidPlan)
        );
        assert_eq!(db.totals(), before);
        assert_eq!(host.snapshot(client.scope, id), lost);
        assert!(dispatcher.pending(id).expect("claimed").is_empty());
        host.store
            .persist(host.history, plan, Some(ticket))
            .expect("leased proof");
        assert_eq!(host.snapshot(client.scope, id).creation(), Creation::Ready);
        assert_eq!(host.store.relinquish(ticket), Err(StoreFailure::StalePlan));
        assert!(dispatcher.pending(id).expect("cancelled").is_empty());
    }
}

#[test]
fn relinquishing_work_neither_suspends_it_nor_disturbs_a_reissued_lease() {
    let (db, host, client, id, dispatcher) = setup();
    let (lost, attempt) = uncertain(&host, client, id);
    let first = lease(&host, attempt);
    host.store.relinquish(first).expect("failed lookup");
    assert_eq!(dispatcher.pending(id).expect("requeued"), vec![attempt]);
    let next = lease(&host, attempt);
    assert!(next.lease() > first.lease());
    assert_eq!(host.store.relinquish(first), Err(StoreFailure::StalePlan));
    let absence = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let plan = CommitPlan::not_applied(&lost, absence).expect("absence plan");
    assert_eq!(
        host.store.persist(host.history, plan, Some(first)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(host.snapshot(client.scope, id), lost);
    assert!(dispatcher.pending(id).expect("claimed").is_empty());
    let records: u32 = db
        .reader()
        .query_row("SELECT count(*) FROM evidence", [], |r| r.get(0))
        .expect("records");
    assert_eq!(records, 0);
    host.store.suspend(next).expect("real no progress");
    assert_eq!(host.store.relinquish(next), Err(StoreFailure::StalePlan));
    assert!(dispatcher.pending(id).expect("suspended").is_empty());
}

#[test]
fn an_unrelated_ticket_or_a_replanned_stale_absence_cannot_retire_the_create() {
    let (_db, host, client, id, dispatcher) = setup();
    let (lost, attempt) = uncertain(&host, client, id);
    let other = host
        .service
        .submit(client.create(2, 4, 5))
        .expect("other task")
        .task;
    let (_, other_attempt) = uncertain(&host, client, other);
    let unrelated = lease(&host, other_attempt);
    let fact = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let plan = CommitPlan::not_applied(&lost, fact).expect("plan");
    assert_eq!(
        host.store.persist(host.history, plan, Some(unrelated)),
        Err(StoreFailure::StalePlan)
    );
    host.store
        .relinquish(unrelated)
        .expect("other lease intact");

    let first = lease(&host, attempt);
    host.service
        .submit(client.remove(3, id, lost.control_version()))
        .expect("newer intent");
    let removed = host.snapshot(client.scope, id);
    let fresh_plan = CommitPlan::not_applied(&removed, fact).expect("replan");
    assert_eq!(
        host.store.persist(host.history, fresh_plan, Some(first)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(host.store.relinquish(first), Err(StoreFailure::StalePlan));
    assert_eq!(host.snapshot(client.scope, id), removed);
    assert_eq!(
        dispatcher.pending(id).expect("fresh inventory"),
        vec![attempt]
    );
    assert!(!dispatcher.release(id).expect("unverified"));
}
