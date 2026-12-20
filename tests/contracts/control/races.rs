//! Notifications may commit after an inspection takes its snapshot and
//! before the driver returns it. Compare each lifetime independently.

use std::cell::Cell;

use ito_contracts::Offline;
use ito_ports::control::{Pending, Progress};
use ito_runtime::WorkerError;

use super::*;

#[test]
fn an_inspection_overtaken_by_a_notification_keeps_the_newer_closure_and_retirement() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let task = binding.attempt.execution.task;
    let removed = host.snapshot(client.scope, task);
    let drained = complete(10, 1);
    let attached = Child {
        detached: false,
        ..drained
    };
    let open = Child {
        closed: false,
        ..attached
    };
    let snapshot = |child| report(action, Outcome::stopping(vec![child]));
    let notifications = host.controls(&Offline);
    assert_eq!(
        notifications.observe(snapshot(open)),
        Ok(Progress::Stopping)
    );

    let calls = Cell::new(0);
    let driver = Driver {
        session: host.session,
        answer: |issued, poll: bool| {
            assert!(poll, "the stop was already sent");
            assert_eq!(issued, action);
            let (prior, current, expected) = match calls.get() {
                0 => (open, attached, Progress::Stopping),
                1 => (attached, drained, Progress::Drained),
                _ => panic!("no inspection after retirement"),
            };
            calls.set(calls.get() + 1);
            let delayed = snapshot(prior);
            assert_eq!(notifications.observe(snapshot(current)), Ok(expected));
            delayed
        },
    };
    let controls = host.controls(&driver);
    assert_eq!(controls.drive(binding), Ok(Progress::Stopping));
    assert_eq!(count(&db, "SELECT closed FROM control_children"), 1);
    assert_eq!(count(&db, "SELECT detached FROM control_children"), 0);
    let after_close = host
        .store
        .control_snapshot(host.history, binding)
        .expect("lookup");
    assert_eq!(
        after_close.pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
    assert_eq!(db.totals().claims, 1);

    assert_eq!(controls.drive(binding), Ok(Progress::Drained));
    assert_eq!(controls.drive(binding), Ok(Progress::Idle));
    assert_eq!(calls.get(), 2);
    let after_detach = host
        .store
        .control_snapshot(host.history, binding)
        .expect("retired");
    assert!(after_detach.retired);
    assert_eq!(after_detach.pending, None);
    assert_eq!(count(&db, "SELECT detached FROM control_children"), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(host.snapshot(client.scope, task), removed);
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(db.totals().claims, 0);
}

#[test]
fn a_mixed_page_writes_only_newer_children_and_rejects_crossed_facts_within_one_child() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let task = binding.attempt.execution.task;
    let removed = host.snapshot(client.scope, task);
    let observe = |a, b| {
        host.controls(&Offline)
            .observe(report(action, Outcome::stopping(vec![a, b])))
    };
    let first = complete(10, 1);
    let last = complete(20, 2);
    let attached = |child| Child {
        detached: false,
        ..child
    };
    let open = |child| Child {
        closed: false,
        ..attached(child)
    };
    assert_eq!(observe(attached(first), open(last)), Ok(Progress::Stopping));

    let injector = rusqlite::Connection::open(db.path()).expect("injector");
    injector
        .execute_batch(
            "CREATE TRIGGER unchanged_first BEFORE UPDATE ON control_children
             WHEN OLD.lifetime=10 BEGIN SELECT RAISE(ABORT, 'stale child updated'); END;",
        )
        .expect("reject even a redundant write to the older child");
    assert_eq!(observe(open(first), attached(last)), Ok(Progress::Stopping));
    assert_eq!(
        count(&db, "SELECT count(*) FROM control_children WHERE closed=1"),
        2
    );
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    injector
        .execute_batch("DROP TRIGGER unchanged_first")
        .expect("allow progress");

    // Combining closed from the previous observation with detached from
    // this one would create a drain proof that the driver never supplied.
    let crossed = Child {
        closed: false,
        ..last
    };
    assert_eq!(observe(first, crossed), Err(WorkerError::UnmatchedReply));
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM control_children WHERE detached=1"
        ),
        0
    );
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 1);
    assert_eq!(host.snapshot(client.scope, task), removed);
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
    assert_eq!(observe(first, last), Ok(Progress::Drained));
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
}
