//! A driver call has escaped transaction B. Only a lookup may follow a
//! failed transaction C, even if the host itself survives the failure.

use std::cell::Cell;

use super::*;
use ito_ports::lifecycle::{Failure, Pending, Progress};
use ito_runtime::lifecycle::drive;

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
        drive(host.store.as_ref(), host.history, binding, &driver),
        Err(Failure::Storage(_))
    ));
    assert!(!host.snapshot(client.scope, id).is_paused());
    assert_eq!(
        host.store
            .lifecycle(host.history, binding)
            .expect("read")
            .pending,
        Some(Pending::Inspect(sent.get().expect("original call")))
    );
    injector
        .execute_batch("DROP TRIGGER abort_pause")
        .expect("restore writes");
    assert_eq!(
        drive(host.store.as_ref(), host.history, binding, &driver),
        Ok(Progress::Applied)
    );
    assert!(host.snapshot(client.scope, id).is_paused());
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
}
