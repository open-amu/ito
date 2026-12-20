//! A driver call has escaped transaction B. Only a lookup may follow a
//! failed transaction C, even if the host itself survives the failure.

use ito_contracts::Offline;
use std::cell::Cell;

use super::*;
use ito_ports::{
    control::{Pending, Progress},
    store::{StoreEpoch, StoreFailure},
};
use ito_runtime::WorkerError;

#[test]
fn failed_control_persistence_immediately_recovers_as_an_inspection() {
    let (db, host, client, binding) = setup();
    let id = binding.attempt.execution.task;
    let current = host.snapshot(client.scope, id);
    host.service
        .submit(client.pause(2, id, current.control_version()))
        .expect("pause");
    let injector = rusqlite::Connection::open(db.path()).expect("injector");
    injector
        .execute_batch(
            "CREATE TRIGGER abort_pause BEFORE INSERT ON events WHEN NEW.kind='paused'
         BEGIN SELECT RAISE(ABORT, 'injected result failure'); END;",
        )
        .expect("fault");
    let sent = Cell::new(None);
    let driver = Driver {
        session: host.session,
        answer: |action, poll: bool| {
            if poll {
                assert_eq!(sent.get(), Some(action));
            } else {
                assert_eq!(sent.replace(Some(action)), None);
            }
            report(action, Outcome::Applied)
        },
    };
    assert!(matches!(
        host.controls(&driver).drive(binding),
        Err(WorkerError::Storage(_))
    ));
    assert!(!host.snapshot(client.scope, id).writers().all_paused());
    assert_eq!(
        host.store
            .control_snapshot(host.history, binding)
            .expect("read")
            .pending,
        Some(Pending::Inspect {
            action: sent.get().expect("original call"),
            offset: 0
        })
    );
    injector
        .execute_batch("DROP TRIGGER abort_pause")
        .expect("restore writes");
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Applied));
    assert!(host.snapshot(client.scope, id).writers().all_paused());
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
}

pub(super) fn abort_control_updates(db: &Database) -> rusqlite::Connection {
    let injector = rusqlite::Connection::open(db.path()).expect("injector");
    injector
        .execute_batch(
            "CREATE TRIGGER abort_control BEFORE UPDATE ON control_actions
             BEGIN SELECT RAISE(ABORT, 'injected control failure'); END;",
        )
        .expect("fault");
    injector
}

#[test]
fn a_double_write_failure_returns_the_key_to_recover_without_restarting_or_resending() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let store = host.store.as_ref();
    let history = host.history;
    let injector = abort_control_updates(&db);
    let sent = Cell::new(None);
    let polls = Cell::new(0);
    let driver = Driver {
        session: host.session,
        answer: |action, poll: bool| {
            if poll {
                assert_eq!(Some(action), sent.get());
                polls.set(polls.get() + 1);
            } else {
                assert_eq!(sent.replace(Some(action)), None);
            }
            report(action, Outcome::stopping(vec![complete(91, 3)]))
        },
    };
    let failure = host.controls(&driver).drive(binding);
    let action = sent.get().expect("authorized call");
    let retry = Err(WorkerError::RetryInspection {
        action,
        cause: StoreFailure::Unavailable,
    });
    assert_eq!(failure, retry);
    assert_eq!(host.controls(&driver).retry_inspection(action), retry);
    assert_eq!(
        store
            .control_snapshot(history, binding)
            .expect("in flight")
            .pending,
        Some(Pending::Dispatching)
    );
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 0);
    assert_eq!(
        count(&db, "SELECT count(*) FROM bindings WHERE active=1"),
        1
    );
    assert_eq!(db.totals().claims, 1);

    injector
        .execute_batch("DROP TRIGGER abort_control")
        .expect("repair");
    let mut foreign = action;
    foreign.history.epoch = StoreEpoch::new(history.epoch.get() + 1).expect("future");
    assert_eq!(
        host.controls(&driver).retry_inspection(foreign),
        Err(WorkerError::Storage(StoreFailure::WrongEpoch))
    );
    for _ in 0..2 {
        assert_eq!(
            host.controls(&driver).retry_inspection(action),
            Ok(Progress::Uncertain)
        );
    }
    assert_eq!(polls.get(), 0);
    assert_eq!(
        store
            .control_snapshot(history, binding)
            .expect("recovered")
            .pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Drained));
    assert_eq!(
        host.controls(&driver).retry_inspection(action),
        Ok(Progress::Drained)
    );
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Idle));
    assert_eq!(polls.get(), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 1);
}

#[test]
fn a_failed_inspection_remains_pollable_without_a_second_recovery_request() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let store = host.store.as_ref();
    let history = host.history;
    host.controls(&Offline)
        .retry_inspection(action)
        .expect("lost answer");
    let driver = Driver {
        session: host.session,
        answer: |expected, poll: bool| {
            assert!(poll);
            assert_eq!(expected, action);
            report(action, Outcome::stopping(vec![complete(92, 1)]))
        },
    };
    let injector = abort_control_updates(&db);
    assert_eq!(
        host.controls(&driver).drive(binding),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    injector
        .execute_batch("DROP TRIGGER abort_control")
        .expect("repair");
    assert_eq!(
        store
            .control_snapshot(history, binding)
            .expect("pollable")
            .pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Drained));
}
