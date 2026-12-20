//! A sealed stop can arrive out of order. Missing slots and unfinished
//! lifetimes each keep the binding active until their own proof arrives.

use ito_contracts::Offline;
use ito_ports::control::{Pending, Progress};
use ito_ports::store::StoreFailure;

use super::*;

fn assert_waiting(host: &Host, action: Action, offset: usize) {
    let snapshot = host
        .store
        .control_snapshot(host.history, action.binding)
        .expect("pending stop");
    assert_eq!(snapshot.pending, Some(Pending::Inspect { action, offset }));
    assert!(!snapshot.retired);
    let task = action.binding.attempt.execution.task;
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
}

#[test]
fn overlapping_pages_fill_gaps_before_revisiting_children_that_have_not_drained() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let task = binding.attempt.execution.task;
    let removed = host.snapshot(client.scope, task);
    let record = |offset, children| {
        host.store
            .record_control(host.history, report(action, page(6, offset, children)))
    };
    let [a, b, c, d, e, f] = [1, 2, 3, 4, 5, 6].map(|key| complete(key * 10, key));
    let open = Child { closed: false, ..a };
    let attached = Child {
        detached: false,
        ..c
    };
    for (offset, children, next, rows, hint) in [
        (0, vec![], 0, 0, Progress::Stopping),
        (3, vec![e, d], 0, 2, Progress::Stopping),
        (3, vec![d, e], 0, 2, Progress::Stopping),
        (0, vec![b, open], 2, 4, Progress::Stopping),
        (2, vec![d, attached], 5, 5, Progress::Stopping),
        (4, vec![e, f], 0, 6, Progress::Stopping),
        (0, vec![a], 2, 6, Progress::Stopping),
    ] {
        assert_eq!(record(offset, children), Ok(hint));
        assert_waiting(&host, action, next);
        assert_eq!(count(&db, "SELECT count(*) FROM control_children"), rows);
        assert_eq!(count(&db, "SELECT child_count FROM control_actions"), 6);
        assert_eq!(db.totals().claims, 1);
        assert_eq!(host.snapshot(client.scope, task), removed);
    }
    assert_eq!(record(2, vec![c]), Ok(Progress::Drained));
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(record(2, vec![c]), Ok(Progress::Drained));
    assert_eq!(record(3, vec![e, d]), Ok(Progress::Drained));
    assert_eq!(record(2, vec![attached]), Ok(Progress::Drained));
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    assert_eq!(
        record(2, vec![complete(31, 7)]),
        Err(StoreFailure::UnmatchedReply)
    );
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 6);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(db.totals().claims, 0);
}

#[test]
fn conflicting_pages_neither_insert_new_slots_nor_advance_matching_children() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let record = |outcome| {
        host.store
            .record_control(host.history, report(action, outcome))
    };
    let [a, b, c, d] = [1, 2, 3, 4].map(|key| complete(key * 10, key));
    let open = Child { closed: false, ..b };
    assert_eq!(record(page(4, 1, vec![open, c])), Ok(Progress::Stopping));
    let crossed = Child {
        detached: false,
        ..b
    };
    let conflicts = [
        page(3, 0, vec![a]),
        page(5, 0, vec![a]),
        page(4, 0, vec![a, complete(21, 2)]),
        page(4, 1, vec![b, complete(30, 8)]),
        page(4, 1, vec![crossed, c]),
        page(4, 0, vec![b]),
        page(4, 0, vec![complete(10, 3)]),
        page(4, 0, vec![complete(25, 1)]),
        page(4, 3, vec![complete(25, 1)]),
        page(4, 0, vec![a, a]),
        page(4, 0, vec![complete(10, 2), b]),
        Outcome::NotApplied,
    ];
    let distinct = u64::try_from(conflicts.len()).expect("small conflict set");
    for conflict in conflicts {
        assert_eq!(record(conflict), Err(StoreFailure::UnmatchedReply));
        assert_waiting(&host, action, 0);
        assert_eq!(count(&db, "SELECT child_count FROM control_actions"), 4);
        assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 2);
        assert_eq!(
            count(&db, "SELECT count(*) FROM control_children WHERE closed=0"),
            1
        );
    }
    assert_eq!(
        count(&db, "SELECT count(*) FROM unmatched_controls"),
        distinct
    );
    assert_eq!(record(page(4, 0, vec![a, b])), Ok(Progress::Stopping));
    assert_waiting(&host, action, 3);
    assert_eq!(record(page(4, 3, vec![d])), Ok(Progress::Drained));
    assert_eq!(
        host.recovery(&Offline)
            .release(binding.attempt.execution.task),
        Ok(true)
    );
}

#[test]
fn invalid_page_bounds_leave_the_original_action_unsealed_and_inspectable() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let finish = |outcome| {
        host.store
            .finish_control(host.history, action, report(action, outcome))
    };
    let a = complete(10, 1);
    let b = complete(20, 2);
    for invalid in [
        page(0, 0, vec![]),
        page(2, 1, vec![]),
        page(2, 1, vec![a, b]),
        page(2, 2, vec![a]),
        page(2, usize::MAX, vec![a]),
    ] {
        assert_eq!(finish(invalid), Err(StoreFailure::UnmatchedReply));
        assert_waiting(&host, action, 0);
        assert_eq!(
            count(&db, "SELECT count(child_count) FROM control_actions"),
            0
        );
        assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 0);
    }
    assert_eq!(finish(page(2, 0, vec![a])), Ok(Progress::Stopping));
    assert_eq!(finish(Outcome::Unknown), Ok(Progress::Stopping));
    assert_eq!(finish(Outcome::Applied), Ok(Progress::Stopping));
    assert_waiting(&host, action, 1);
    assert_eq!(finish(page(2, 1, vec![b])), Ok(Progress::Drained));
}

#[test]
fn a_failed_final_page_rolls_back_its_updates_and_keeps_the_earlier_page() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let record = |children| {
        host.store
            .record_control(host.history, report(action, page(2, 0, children)))
    };
    let a = complete(10, 1);
    let b = complete(20, 2);
    let open = Child { closed: false, ..a };
    assert_eq!(record(vec![open]), Ok(Progress::Stopping));
    let fault = rusqlite::Connection::open(db.path()).expect("injector");
    fault
        .execute_batch(
            "CREATE TRIGGER abort_drain BEFORE UPDATE ON bindings WHEN NEW.active=0
         BEGIN SELECT RAISE(ABORT, 'injected drain failure'); END;",
        )
        .expect("inject final failure");
    assert!(record(vec![a, b]).is_err());
    assert_waiting(&host, action, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 1);
    assert_eq!(count(&db, "SELECT closed FROM control_children"), 0);
    assert_eq!(db.totals().claims, 1);
    fault
        .execute_batch("DROP TRIGGER abort_drain")
        .expect("repair");
    assert_eq!(record(vec![a, b]), Ok(Progress::Drained));
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 2);
}
