//! A writer from a retired delivery can appear after a retry was authorized.

use ito_contracts::{Client, Database, Host, writer};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Creation, Desired, NonExecution, NonExecutionProof,
    Task, TransitionError,
};
use ito_engine::reconcile_create;
use ito_ports::{
    acceptance::EngineService,
    delivery::{
        CreateEvidence::{Bound, NotApplied, OutcomeUnknown},
        DeliveryStore,
    },
};
use ito_sqlite::{InventoryTicket, StoreError};

fn claim_inventory(host: &Host, attempt: CreateAttempt) -> Option<InventoryTicket> {
    host.store
        .claim_inventory(host.history, attempt)
        .expect("check inventory")
}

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
    let expected = host.observe(&second, Bound(older));
    assert!(db.stops().is_empty());
    host.close();

    let host = db.reopen();
    let id = current.execution.task;
    let blocked = host.snapshot(client.scope, id);
    assert_eq!(blocked, expected.mark_uncertain(current).expect("restart"));
    assert!(blocked.is_frozen());
    assert_eq!(blocked.creation(), Creation::Uncertain(current.number));
    assert_eq!(blocked.writers().historical(), &[older]);
    assert_eq!(reconcile_create(&blocked, Bound(older)), Ok(None));
    assert!(claim_inventory(&host, older.attempt).is_some());
    assert!(claim_inventory(&host, current).is_some());
    let remove = client.remove(11, id, blocked.control_version());
    host.service
        .submit(remove)
        .expect("remove while retry is outstanding");
    assert_eq!(db.stops(), vec![9]);
    let removed = host.snapshot(client.scope, id);
    assert_eq!(
        reconcile_create(&removed, OutcomeUnknown(current)),
        Ok(None)
    );
    assert!(claim_inventory(&host, current).is_some());
    let final_task = host.observe(&removed, writer(current, 7));
    assert_eq!(final_task.desired(), Desired::Removed);
    assert!(final_task.is_frozen());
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
    let unverified = reconcile_create(&ready, Bound(skipped))
        .expect("older number")
        .expect("needs verification");
    let before = db.totals();
    assert!(matches!(
        host.store.commit_transition(host.history, unverified),
        Err(StoreError::UnmatchedEvidence)
    ));
    assert_eq!(db.totals(), before);
    assert_eq!(host.snapshot(client.scope, current.execution.task), ready);
    assert_eq!(claim_inventory(&host, current), None);

    let frozen = host.observe(&ready, Bound(older));
    host.close();
    let host = db.reopen();
    let blocked = host.snapshot(client.scope, current.execution.task);
    assert_eq!(blocked, frozen);
    assert!(blocked.is_frozen());
    assert_eq!(blocked.creation(), Creation::Ready);
    assert_eq!(blocked.writers().historical(), &[older]);
    let fresh = CreateAttempt {
        number: Attempt::new(4).expect("new attempt"),
        ..current
    };
    assert_eq!(blocked.dispatch(fresh), Err(TransitionError::NotReady));
    let check = claim_inventory(&host, current).expect("retired successor");
    let found = host.observe(&blocked, writer(check.attempt(), 7));
    assert!(matches!(found.creation(), Creation::Quarantined { .. }));
    assert_eq!(found.writers().historical(), &[older]);
    assert!(db.stops().is_empty());
}

#[test]
fn historical_inventory_can_record_more_writers_and_recheck_a_superseded_successor() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (second, older, current) = retry(&host, client);
    let ready = retired(&host, &second, current);
    let task = current.execution.task;
    host.service
        .submit(client.remove(11, task, ready.control_version()))
        .expect("remove");
    let removed = host.snapshot(client.scope, task);
    assert_eq!(removed.creation(), Creation::Superseded);
    let frozen = host.observe(&removed, Bound(older));
    let lookup = claim_inventory(&host, older.attempt).expect("older delivery");
    let negative = NotApplied(NonExecution {
        attempt: lookup.attempt(),
        proof: NonExecutionProof::CompleteInventory,
    });
    assert_eq!(reconcile_create(&frozen, negative), Ok(None));
    let extended = host.observe(&frozen, writer(lookup.attempt(), 8));
    assert_eq!(extended.writers().historical().len(), 2);
    let latest = claim_inventory(&host, current).expect("superseded successor");
    let conflict = host.observe(&extended, writer(latest.attempt(), 7));
    assert_eq!(host.snapshot(client.scope, task), conflict);
    assert_eq!(db.stops(), vec![7, 8, 9]);
}

#[test]
fn binding_the_successor_does_not_thaw_the_output_or_stop_running_writers() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (second, older, current) = retry(&host, client);
    let frozen = host.observe(&second, Bound(older));
    let bound = host.observe(&frozen, writer(current, 7));
    assert!(matches!(bound.creation(), Creation::Bound(..)));
    assert!(bound.is_frozen());
    assert_eq!(bound.desired(), Desired::Run);
    assert!(db.stops().is_empty());
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, current.execution.task), bound);
    for (task, kind, creation) in [
        (&frozen, "historical_writer", "dispatching"),
        (&bound, "bound", "bound"),
    ] {
        let event: (String, String, bool) = db
            .reader()
            .query_row(
                "SELECT kind, creation, frozen FROM events WHERE task_id=?1 AND revision=?2",
                [current.execution.task.get(), task.revision().get()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read committed event");
        assert_eq!(event, (kind.into(), creation.into(), true));
    }
}
