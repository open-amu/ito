//! Pause and resume are versioned intents with independent, replayable receipts.

#[path = "intent/ordering.rs"]
mod ordering;

use std::{sync::Barrier, thread};

use ito_contracts::{Client, Database, Host, Totals};
use ito_domain::{Desired, TransitionError};
use ito_engine::{PlanError, plan_pause};
use ito_ports::{
    acceptance::{AcceptanceStore, Command, EngineService, Receipt},
    store::StoreFailure,
};
use ito_runtime::ServiceError::{Planning, Storage};
use ito_sqlite::StoreError;

fn accepted() -> (Database, Host, Client, Receipt) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host.service.submit(client.create(1, 2, 3)).expect("create");
    (db, host, client, first)
}

#[test]
fn replay_precedes_version_checks_but_still_verifies_the_entire_command() {
    let (db, host, client, first) = accepted();
    let id = first.task;
    let pause = client.pause(2, id, first.control_version);
    let paused = host.service.submit(pause).expect("pause");
    let resume = client.resume(3, id, paused.control_version);
    let resumed = host.service.submit(resume).expect("resume");
    assert_ne!(paused.operation, resumed.operation);
    assert_eq!(
        (paused.control_version.get(), resumed.control_version.get()),
        (2, 3)
    );

    let remove = client.remove(4, id, resumed.control_version);
    let removed = host.service.submit(remove).expect("terminal");
    host.close();
    db.advance(20);
    let host = db.reopen();
    assert_eq!(host.service.submit(pause), Ok(paused));
    assert_eq!(host.service.submit(resume), Ok(resumed));
    for conflict in [
        client.resume(2, id, first.control_version),
        client.remove(2, id, first.control_version),
        client.pause(2, id, resumed.control_version),
    ] {
        assert_eq!(
            host.service.submit(conflict),
            Err(Storage(StoreFailure::RequestConflict))
        );
    }
    let live = host.client(1);
    for command in [
        live.pause(5, id, removed.control_version),
        live.resume(6, id, removed.control_version),
    ] {
        assert_eq!(
            host.service.submit(command),
            Err(Planning(PlanError::Transition(
                TransitionError::AlreadyRemoved
            )))
        );
    }
    assert_eq!(
        db.totals(),
        Totals {
            receipts: 4,
            operations: 4,
            events: 4,
            ..Totals::created(1)
        }
    );
}

#[test]
fn competing_changes_at_one_control_version_have_exactly_one_winner() {
    let (db, host, client, first) = accepted();
    let gate = Barrier::new(2);
    let submit = |request| {
        gate.wait();
        host.service.submit(request)
    };
    let results = thread::scope(|threads| {
        let pause = threads.spawn(|| submit(client.pause(2, first.task, first.control_version)));
        let remove = submit(client.remove(3, first.task, first.control_version));
        [pause.join().expect("pause worker"), remove]
    });
    let winner = results
        .iter()
        .find_map(|r| r.as_ref().ok())
        .expect("winner");
    let loser = results
        .iter()
        .find_map(|r| r.as_ref().err())
        .expect("loser");
    assert_eq!(
        *loser,
        Planning(PlanError::Transition(TransitionError::VersionConflict {
            expected: first.control_version,
            actual: winner.control_version,
        }))
    );
    let task = host.snapshot(client.scope, first.task);
    assert_eq!(task.revision().get(), 2);
    assert_eq!(
        task.desired(),
        if results[0].is_ok() {
            Desired::Paused
        } else {
            Desired::Removed
        }
    );
    assert_eq!(db.totals().operations, 2);
}

#[test]
fn intent_plans_cannot_cross_principals_commands_or_the_acceptance_boundary() {
    let (db, host, client, first) = accepted();
    let stranger = host.client(2);
    let pause = client.pause(2, first.task, first.control_version);
    let Command::Pause(command) = pause.command else {
        unreachable!()
    };
    let ready = host.snapshot(client.scope, first.task);
    let plan = plan_pause(command, Some(&ready)).expect("eligible");
    let foreign = stranger.pause(2, first.task, first.control_version);
    assert_eq!(
        host.service.submit(foreign),
        Err(Planning(PlanError::TaskNotFound))
    );
    assert_eq!(
        host.store.commit(foreign, plan.clone()),
        Err(StoreFailure::Unauthorized)
    );
    let wrong = client.resume(2, first.task, first.control_version);
    assert_eq!(
        host.store.commit(wrong, plan.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert!(matches!(
        host.store.commit_transition(host.history, plan.clone()),
        Err(StoreError::InvalidPlan)
    ));
    host.store.revoke(client.scope.principal).expect("revoke");
    assert_eq!(
        host.store.commit(pause, plan),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn an_event_failure_rolls_back_the_intent_operation_and_receipt() {
    let (db, host, client, first) = accepted();
    let pause = client.pause(2, first.task, first.control_version);
    let fault = rusqlite::Connection::open(db.path()).expect("inject connection");
    fault
        .execute_batch(
            "CREATE TRIGGER skip_pause BEFORE INSERT ON events WHEN NEW.kind='pause'
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .expect("skip event");
    assert_eq!(
        host.service.submit(pause),
        Err(Storage(StoreFailure::Corrupt))
    );
    assert_eq!(
        host.snapshot(client.scope, first.task).desired(),
        Desired::Run
    );
    assert_eq!(db.totals(), Totals::created(1));
    fault
        .execute_batch("DROP TRIGGER skip_pause")
        .expect("remove injected fault");
    let paused = host.service.submit(pause).expect("retry untouched version");
    assert_eq!(paused.sequence.get(), 2);
}
