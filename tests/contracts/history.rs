//! A writer from a retired delivery can appear after a retry was authorized.

use ito_contracts::{Client, Database, Host, writer};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Creation, Desired, NonExecution, NonExecutionProof,
    Task, TransitionError,
};
use ito_ports::{
    driver::CreateEvidence::{NotApplied, OutcomeUnknown},
    service::EngineService,
    store::CommitPlan,
};
use ito_sqlite::StoreError;

fn retired(host: &Host, task: &Task, attempt: CreateAttempt) -> Task {
    let unknown = host.observe(task, OutcomeUnknown(attempt));
    host.observe(
        &unknown,
        NotApplied(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        }),
    )
}

fn retry(host: &Host, client: Client) -> (Task, Binding, CreateAttempt) {
    let receipt = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let ready = host.snapshot(client.scope, receipt.task);
    let (first, attempt) = host.dispatch(&ready, 1);
    let absent = retired(host, &first, attempt);
    // Leave a gap to distinguish an older number from an actual retired delivery.
    let (second, current) = host.dispatch(&absent, 3);
    let older = Binding {
        attempt,
        id: BindingId::new(9).expect("older writer"),
    };
    (second, older, current)
}

#[test]
fn a_historical_writer_does_not_discard_the_successor_or_either_stop() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (second, older, current) = retry(&host, client);
    let conflict = CommitPlan::historical_writer(&second, older)
        .expect("older attempt")
        .expect("new evidence");
    let expected = conflict.next().clone();
    host.store
        .commit_transition(host.history, conflict)
        .expect("freeze output");
    assert!(db.stops().is_empty());
    host.close();

    let host = db.reopen();
    let id = current.execution.task;
    let blocked = host.snapshot(client.scope, id);
    assert_eq!(blocked, expected);
    assert_eq!(blocked.creation(), Creation::Dispatching(current.number));
    assert_eq!(blocked.historical_writers(), &[older]);
    assert_eq!(CommitPlan::historical_writer(&blocked, older), Ok(None));
    for attempt in [older.attempt, current] {
        assert!(
            host.store
                .lease_inventory(host.history, attempt)
                .expect("check both deliveries")
                .is_some()
        );
    }
    let remove = client.remove(11, id, blocked.control_version());
    host.service
        .submit(remove)
        .expect("remove while retry is outstanding");
    assert_eq!(db.stops(), vec![9]);
    let removed = host.snapshot(client.scope, id);
    let final_task = host.observe(&removed, writer(current, 7));
    assert_eq!(final_task.desired(), Desired::Removed);
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, id), final_task);
    assert_eq!(db.stops(), vec![7, 9]);
}

#[test]
fn only_a_real_retired_delivery_can_freeze_a_later_ready_action() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (second, older, current) = retry(&host, client);
    let ready = retired(&host, &second, current);
    let skipped = Binding {
        attempt: CreateAttempt {
            number: Attempt::new(2).expect("gap"),
            ..older.attempt
        },
        ..older
    };
    let unverified = CommitPlan::historical_writer(&ready, skipped)
        .expect("older number")
        .expect("needs verification");
    let before = db.totals();
    assert!(matches!(
        host.store.commit_transition(host.history, unverified),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(db.totals(), before);

    let conflict = CommitPlan::historical_writer(&ready, older)
        .expect("retired delivery")
        .expect("needs verification");
    host.store
        .commit_transition(host.history, conflict)
        .expect("store conflicting evidence");
    host.close();
    let host = db.reopen();
    let blocked = host.snapshot(client.scope, current.execution.task);
    assert_eq!(blocked.creation(), Creation::Ready);
    assert_eq!(blocked.historical_writers(), &[older]);
    let fresh = CreateAttempt {
        number: Attempt::new(4).expect("new attempt"),
        ..current
    };
    assert_eq!(blocked.dispatch(fresh), Err(TransitionError::NotReady));
}
