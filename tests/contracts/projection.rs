//! Persistence of the E0 decision table. No driver is launched by these tests.

use ito_contracts::{Database, Totals, writer};
use ito_domain::{Attempt, CreateAttempt, Creation, Desired, NonExecution, NonExecutionProof};
use ito_engine::plan_dispatch;
use ito_ports::{
    acceptance::EngineService,
    delivery::{
        CreateEvidence::{NotApplied, OutcomeUnknown},
        DeliveryStore,
    },
    store::Claim,
};
use ito_sqlite::StoreError;

#[test]
fn contradictory_evidence_prevents_an_already_planned_retry_after_reopening() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let ready = host.snapshot(client.scope, first.task);
    let (sent, attempt) = host.dispatch(&ready, 3);
    let lost = host.observe(&sent, OutcomeUnknown(attempt));
    let retired = host.observe(
        &lost,
        NotApplied(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    assert!(!retired.is_frozen());
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, first.task), retired);
    assert_eq!(retired.last_attempt(), Some(attempt.number));
    let next = CreateAttempt {
        number: Attempt::new(4).expect("next"),
        ..attempt
    };
    let stale =
        plan_dispatch(&retired, next, Claim::held_by(&retired), None).expect("eligible retry");
    let blocked = host.observe(&retired, writer(attempt, 9));
    assert!(matches!(blocked.creation(), Creation::Quarantined { .. }));
    assert!(blocked.is_frozen());
    assert!(db.stops().is_empty());
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, first.task), blocked);
    assert!(matches!(
        host.store.commit_transition(host.history, stale),
        Err(StoreError::StalePlan)
    ));
    let remove = client.remove(11, first.task, first.control_version);
    let removed = host
        .service
        .submit(remove)
        .expect("retain inventory and stop");
    assert_eq!(removed.revision.get(), blocked.revision().get() + 1);
    assert_eq!(db.stops(), vec![9]);
    assert_eq!(
        db.totals(),
        Totals {
            operations: 2,
            receipts: 2,
            effects: 2,
            events: 6,
            ..Totals::created(1)
        }
    );
}

#[test]
fn timeout_wakes_an_inventory_suspended_while_the_call_was_in_flight() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let accepted = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let ready = host.snapshot(client.scope, accepted.task);
    let (_, attempt) = host.dispatch(&ready, 1);
    host.service
        .submit(client.remove(11, accepted.task, accepted.control_version))
        .expect("remove");
    let removed = host.snapshot(client.scope, accepted.task);
    host.close();

    // Older stores allowed an early lookup to report no progress.
    let changed = rusqlite::Connection::open(db.path())
        .expect("open previous store")
        .execute(
            "UPDATE inventories SET status='suspended', lease=1
             WHERE execution_id=?1 AND attempt=?2 AND status='pending'",
            [attempt.execution.id.get(), attempt.number.get()],
        )
        .expect("suspend early lookup");
    assert_eq!(changed, 1);

    let host = db.reopen();
    let lost = host.snapshot(client.scope, accepted.task);
    assert_eq!(
        lost,
        removed.mark_uncertain(attempt).expect("recovered on open")
    );
    let ticket = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("timeout wakes the suspended lookup");
    assert_eq!(ticket.revision(), lost.revision().get());
    assert_eq!(ticket.serial(), 2);
    let bound = host.observe(&lost, writer(ticket.attempt(), 9));
    assert_eq!(bound.desired(), Desired::Removed);
    assert_eq!(db.stops(), vec![9]);
    assert!(matches!(
        host.store.suspend_inventory(ticket),
        Err(StoreError::StalePlan)
    ));
}

#[test]
fn a_suspended_inventory_survives_restart_and_a_late_ticket_cannot_pause_new_work() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, first.task), 1);
    let bound = host.observe(&sent, writer(attempt, 9));
    let conflict = host.observe(&bound, writer(attempt, 7));
    let ticket = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("pending");
    host.store.suspend_inventory(ticket).expect("no progress");
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, first.task), conflict);
    assert!(
        host.store
            .claim_inventory(host.history, attempt)
            .expect("check suspension")
            .is_none()
    );
    host.store
        .resume_inventory(host.history, attempt)
        .expect("explicit recheck");
    let stale = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("resumed");
    let extended = host.observe(&conflict, writer(attempt, 8));
    assert!(matches!(
        host.store.suspend_inventory(stale),
        Err(StoreError::StalePlan)
    ));
    let renewed = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("new fact");
    host.store.suspend_inventory(renewed).expect("pause again");
    assert_eq!(host.snapshot(client.scope, first.task), extended);
    assert!(db.stops().is_empty());
    let remove = client.remove(11, first.task, first.control_version);
    host.service
        .submit(remove)
        .expect("stop all verified writers");
    assert!(
        host.store
            .claim_inventory(host.history, attempt)
            .expect("still suspended")
            .is_none()
    );
    assert_eq!(db.stops(), vec![7, 8, 9]);
    host.close();

    let host = db.reopen();
    let removed = host.snapshot(client.scope, first.task);
    assert_eq!(removed.desired(), Desired::Removed);
    assert_eq!(
        removed.writers().quarantined(),
        extended.writers().quarantined()
    );
    let final_task = host.observe(&removed, writer(attempt, 10));
    assert_eq!(host.snapshot(client.scope, first.task), final_task);
    assert_eq!(db.stops(), vec![7, 8, 9, 10]);
    assert!(
        host.store
            .claim_inventory(host.history, attempt)
            .expect("new binding wakes inventory")
            .is_some()
    );
}
