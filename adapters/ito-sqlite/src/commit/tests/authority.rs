//! A valid command, driver plan or inventory ticket cannot substitute for
//! the distinct checks required by another transaction entry point.

use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, NonExecution, NonExecutionProof};
use ito_ports::{acceptance::Pause, delivery::DeliveryStore, recovery::RecoveryStore};

use super::*;

#[test]
fn crossed_acceptance_delivery_and_release_leave_the_reservation_intact() {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    let reader = open::reader(&path).expect("reader");
    let history = request.scope.history();
    let attempt = CreateAttempt {
        execution: create.next().execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    let dispatch = CommitPlan::dispatch(create.next(), attempt).expect("dispatch");
    assert_eq!(
        store.commit(request, dispatch.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.persist(history, create.clone(), None),
        Err(StoreFailure::InvalidPlan)
    );
    for plan in [&create, &dispatch] {
        assert_eq!(
            store.release_claim(history, plan.clone()),
            Err(StoreFailure::InvalidPlan)
        );
    }
    assert_acceptance(&reader, 0);
    let receipt = store.commit(request, create).expect("reservation retained");
    assert_eq!(receipt.sequence.get(), 1);
    assert_acceptance(&reader, 1);
    store.persist(history, dispatch, None).expect("dispatch");
    assert_eq!(
        store.receipt(request.scope, receipt.request),
        Ok(Some(receipt))
    );
}

#[test]
fn a_live_inventory_ticket_cannot_authorize_commands_backup_actions_or_a_control_reply() {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    let history = request.scope.history();
    let attempt = CreateAttempt {
        execution: create.next().execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    let dispatch = CommitPlan::dispatch(create.next(), attempt).expect("dispatch");
    let lost = CommitPlan::uncertain(dispatch.next(), attempt).expect("unknown");
    let current = lost.next();
    let receipt = store.commit(request, create).expect("accept");
    store
        .persist(history, dispatch.clone(), None)
        .expect("dispatch");
    store.persist(history, lost.clone(), None).expect("unknown");
    let ticket = store
        .claim_inventory(history, attempt)
        .expect("lookup")
        .expect("ticket");

    let pause = CommitPlan::pause(
        current,
        Pause {
            request: RequestId::new(9).expect("new request"),
            task: receipt.task,
            expected: current.control_version(),
        },
    )
    .expect("intent");
    let hold = CommitPlan::restore_hold(current)
        .expect("restore")
        .expect("hold");
    let verified = CommitPlan::restore_verified(hold.next(), &[]).expect("verified");
    let binding = Binding {
        attempt,
        id: BindingId::new(10).expect("writer"),
    };
    let bound = CommitPlan::bind(current, binding).expect("binding");
    let observed = CommitPlan::observed_pause(bound.next(), binding, true).expect("observed");
    for plan in [pause, hold, verified, observed] {
        assert_eq!(
            store.persist(history, plan.clone(), Some(ticket)),
            Err(StoreFailure::InvalidPlan)
        );
        assert!(matches!(
            store.commit_transition(history, plan.clone()),
            Err(StoreError::InvalidPlan)
        ));
        assert_eq!(
            store.release_claim(history, plan),
            Err(StoreFailure::InvalidPlan)
        );
    }
    for plan in [&dispatch, &lost] {
        assert_eq!(
            store.persist(history, plan.clone(), Some(ticket)),
            Err(StoreFailure::InvalidPlan)
        );
    }
    assert_eq!(
        store.task(request.scope, receipt.task),
        Ok(Some(current.clone()))
    );
    let proof = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absence = CommitPlan::not_applied(current, proof).expect("proof");
    store
        .persist(history, absence.clone(), Some(ticket))
        .expect("ticket retained");
    assert_eq!(
        store.task(request.scope, receipt.task),
        Ok(Some(absence.next().clone()))
    );
    assert_eq!(store.relinquish(ticket), Err(StoreFailure::StalePlan));
}
