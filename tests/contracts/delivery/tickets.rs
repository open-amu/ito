//! Only the active inventory worker can retire an uncertain delivery or return its ticket.

use ito_contracts::{Client, Host, Offline};
use ito_domain::{CreateAttempt, Creation, NonExecution, NonExecutionProof, Task, TaskId};
use ito_ports::{
    acceptance::EngineService,
    delivery::{CreateEvidence, DeliveryStore},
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

fn claim_inventory(host: &Host, attempt: CreateAttempt) -> InventoryTicket {
    host.store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("pending")
}

#[test]
fn both_commit_entry_points_reject_absence_without_the_actual_inventory_ticket() {
    for proof in [
        NonExecutionProof::CompleteInventory,
        NonExecutionProof::IdempotencyRecord,
    ] {
        let (db, host, client, id) = setup();
        let (lost, attempt) = uncertain(&host, client, id);
        let plan = CommitPlan::not_applied(&lost, NonExecution { attempt, proof }).expect("plan");
        let before = db.totals();
        let ticket = claim_inventory(&host, attempt);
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
        assert!(
            host.delivery(&Offline)
                .pending(id)
                .expect("claimed")
                .is_empty()
        );
        host.store
            .persist(host.history, plan, Some(ticket))
            .expect("proof with a ticket");
        assert_eq!(host.snapshot(client.scope, id).creation(), Creation::Ready);
        assert_eq!(host.store.relinquish(ticket), Err(StoreFailure::StalePlan));
        assert!(
            host.delivery(&Offline)
                .pending(id)
                .expect("cancelled")
                .is_empty()
        );
    }
}

#[test]
fn relinquishing_work_neither_suspends_it_nor_disturbs_a_reissued_ticket() {
    let (db, host, client, id) = setup();
    let (lost, attempt) = uncertain(&host, client, id);
    let first = claim_inventory(&host, attempt);
    host.store.relinquish(first).expect("failed lookup");
    assert_eq!(
        host.delivery(&Offline).pending(id).expect("requeued"),
        vec![attempt]
    );
    let next = claim_inventory(&host, attempt);
    assert!(next.serial() > first.serial());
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
    assert!(
        host.delivery(&Offline)
            .pending(id)
            .expect("claimed")
            .is_empty()
    );
    let records: u32 = db
        .reader()
        .query_row("SELECT count(*) FROM evidence", [], |r| r.get(0))
        .expect("records");
    assert_eq!(records, 0);
    host.store.suspend(next).expect("real no progress");
    assert_eq!(host.store.relinquish(next), Err(StoreFailure::StalePlan));
    assert!(
        host.delivery(&Offline)
            .pending(id)
            .expect("suspended")
            .is_empty()
    );
}

#[test]
fn an_unrelated_ticket_or_a_replanned_stale_absence_cannot_retire_the_create() {
    let (_db, host, client, id) = setup();
    let (lost, attempt) = uncertain(&host, client, id);
    let other = host
        .service
        .submit(client.create(2, 4, 5))
        .expect("other task")
        .task;
    let (_, other_attempt) = uncertain(&host, client, other);
    let unrelated = claim_inventory(&host, other_attempt);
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
        .expect("other ticket intact");

    let first = claim_inventory(&host, attempt);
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
        host.delivery(&Offline)
            .pending(id)
            .expect("fresh inventory"),
        vec![attempt]
    );
    assert!(!host.recovery(&Offline).release(id).expect("unverified"));
}

#[test]
fn a_conflicting_absence_cannot_bypass_the_inventory_ticket() {
    use ito_domain::CreateOutcome;

    for proof in [
        NonExecutionProof::CompleteInventory,
        NonExecutionProof::IdempotencyRecord,
    ] {
        let (db, host, client, id) = setup();
        let (lost, attempt) = uncertain(&host, client, id);
        let stale = claim_inventory(&host, attempt);
        let bound = host.observe(&lost, ito_contracts::writer(attempt, 9));
        let conflict =
            CommitPlan::compare_create_outcome(&bound, attempt, CreateOutcome::NotApplied(proof))
                .expect("same attempt")
                .expect("contradiction");
        let before = db.totals();
        assert_eq!(
            host.store.persist(host.history, conflict.clone(), None),
            Err(StoreFailure::InvalidPlan)
        );
        assert!(matches!(
            host.store.commit_transition(host.history, conflict.clone()),
            Err(StoreError::InvalidPlan)
        ));
        assert_eq!(
            host.store.persist(host.history, conflict, Some(stale)),
            Err(StoreFailure::StalePlan)
        );
        assert_eq!(db.totals(), before);
        assert_eq!(host.snapshot(client.scope, id), bound);
        assert!(
            host.delivery(&Offline)
                .pending(id)
                .expect("resolved")
                .is_empty()
        );
    }
}
