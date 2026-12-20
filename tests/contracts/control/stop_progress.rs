//! Page availability and unfinished handles require different scheduling.
//! Late observations cannot turn partial facts into a drain proof.

use ito_contracts::Offline;
use ito_ports::{control::Progress, store::StoreFailure};

use super::*;

#[test]
fn only_fresh_pages_prompt_immediate_followup_on_a_synchronous_lookup() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let finish = |outcome| {
        host.store
            .finish_control(host.history, action, report(action, outcome))
    };
    let first = complete(1, 1);
    let last = complete(2, 2);
    let open = Child {
        closed: false,
        ..last
    };
    for (reply, hint) in [
        (Outcome::Applied, Progress::Stopping),
        (page(2, 0, vec![]), Progress::Paging),
        (page(2, 0, vec![]), Progress::Stopping),
        (page(2, 0, vec![first]), Progress::Paging),
        (page(2, 0, vec![first]), Progress::Stopping),
        (page(2, 1, vec![open]), Progress::Stopping),
        (page(2, 1, vec![open]), Progress::Stopping),
    ] {
        assert_eq!(finish(reply), Ok(hint));
        assert_eq!(db.totals().claims, 1);
    }
    assert_eq!(finish(page(2, 1, vec![last])), Ok(Progress::Drained));
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(
        host.recovery(&Offline)
            .release(action.binding.attempt.execution.task),
        Ok(true)
    );
}

#[test]
fn delayed_and_duplicate_observations_cannot_rewrite_children_or_prompt_busy_polling() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let task = binding.attempt.execution.task;
    let observe = |children| {
        host.store
            .record_control(host.history, report(action, page(2, 0, children)))
    };
    let first = complete(1, 1);
    let last = complete(2, 2);
    let current = Child {
        detached: false,
        ..first
    };
    let old = Child {
        closed: false,
        ..current
    };
    let earlier = Child {
        stopped: false,
        ..old
    };
    let other = Child {
        detached: false,
        ..last
    };
    assert_eq!(observe(vec![current]), Ok(Progress::Paging));
    assert_eq!(observe(vec![old]), Ok(Progress::Stopping));
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    assert_eq!(observe(vec![old, other]), Ok(Progress::Stopping));
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 2);
    assert_eq!(observe(vec![current, other]), Ok(Progress::Stopping));

    let injector = rusqlite::Connection::open(db.path()).expect("injector");
    injector
        .execute_batch(
            "CREATE TRIGGER no_replay BEFORE UPDATE ON control_children
         BEGIN SELECT RAISE(ABORT, 'unexpected child update'); END;",
        )
        .expect("guard unchanged observations");
    let before = host.snapshot(client.scope, task);
    for late in [earlier, old, current] {
        assert_eq!(observe(vec![other, late]), Ok(Progress::Stopping));
    }
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals().claims, 1);

    let crossed = Child {
        closed: false,
        ..first
    };
    for invalid in [
        vec![crossed, other],
        vec![old, complete(3, 3)],
        vec![
            old,
            Child {
                native: NonZeroU64::MAX,
                ..other
            },
        ],
    ] {
        assert_eq!(observe(invalid), Err(StoreFailure::UnmatchedReply));
    }
    assert_eq!(
        host.store.finish_control(
            host.history,
            action,
            report(action, page(2, 0, vec![earlier, other]))
        ),
        Ok(Progress::Stopping)
    );
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 3);
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
    injector
        .execute_batch("DROP TRIGGER no_replay")
        .expect("repair");
    assert_eq!(observe(vec![first, last]), Ok(Progress::Drained));
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(observe(vec![current, other]), Ok(Progress::Drained));
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 3);
}
