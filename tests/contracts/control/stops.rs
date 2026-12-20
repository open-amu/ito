//! Delivery acknowledgement alone is insufficient. Every member of the
//! sealed child inventory must be stopped, closed and detached.

use ito_contracts::Offline;
use ito_ports::control::Progress;
use ito_ports::store::StoreFailure;

use super::*;

#[test]
fn a_missing_child_or_recycled_native_number_cannot_release_a_claim() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let id = binding.attempt.execution.task;
    assert_eq!(
        host.store
            .record_control(host.history, report(action, Outcome::Applied)),
        Ok(Progress::Stopping)
    );
    assert!(
        !host
            .recovery(&Offline)
            .release(id)
            .expect("no child inventory")
    );
    let a = complete(40, 10);
    let b = complete(41, 11);
    let opening = vec![
        a,
        Child {
            stopped: false,
            closed: false,
            detached: false,
            ..b
        },
    ];
    assert_eq!(
        host.store
            .record_control(host.history, report(action, Outcome::stopping(opening))),
        Ok(Progress::Stopping)
    );
    host.close();

    let host = db.reopen();
    let record = |list| {
        host.store
            .record_control(host.history, report(action, Outcome::stopping(list)))
    };
    for wrong in [
        vec![],
        vec![a],
        vec![a, a],
        vec![a, complete(42, 11)],
        vec![a, complete(41, 12)],
        vec![a, b, complete(42, 12)],
    ] {
        assert_eq!(record(wrong), Err(StoreFailure::UnmatchedReply));
        assert!(!host.recovery(&Offline).release(id).expect("not drained"));
    }
    for incomplete in [
        Child {
            closed: false,
            detached: false,
            ..b
        },
        Child {
            detached: false,
            ..b
        },
    ] {
        assert_eq!(record(vec![incomplete, a]), Ok(Progress::Stopping));
        assert!(!host.recovery(&Offline).release(id).expect("not detached"));
    }
    // The older observation of A cannot cancel the final proof for B.
    assert_eq!(
        record(vec![Child { closed: false, ..a }, b]),
        Ok(Progress::Drained)
    );
    assert!(host.recovery(&Offline).release(id).expect("all drained"));
    assert_eq!(record(vec![a, b]), Ok(Progress::Drained));
    assert_eq!(db.totals().claims, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 2);
}

#[test]
fn stop_dispatch_survives_process_loss_without_automatic_resend() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let sent = start(&host, binding);
    host.close();

    let host = db.reopen();
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM outbox WHERE kind='stop' AND state='uncertain'"
        ),
        1
    );
    let step = |outcome: Outcome| {
        let driver = Driver {
            session: host.session,
            answer: |actual, poll: bool| {
                assert!(poll);
                assert_eq!(actual, sent);
                report(actual, outcome.clone())
            },
        };
        host.controls(&driver).drive(binding)
    };
    assert_eq!(step(Outcome::Unknown), Ok(Progress::Uncertain));
    assert_eq!(step(Outcome::NotApplied), Ok(Progress::NotApplied));
    let retry = start(&host, binding);
    assert_ne!(sent.id, retry.id);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM attempts WHERE dispatch_revision IS NULL"
        ),
        2
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM attempts WHERE was_uncertain=1"),
        1
    );
    let proof = Outcome::stopping(vec![complete(222, 10)]);
    assert_eq!(
        host.store
            .record_control(host.history, report(sent, proof.clone())),
        Err(StoreFailure::UnmatchedReply)
    );
    assert_eq!(
        host.store
            .record_control(host.history, report(retry, proof)),
        Ok(Progress::Drained)
    );
}

#[test]
fn an_ignored_second_child_write_rolls_back_the_entire_inventory() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let fault = rusqlite::Connection::open(db.path()).expect("injector");
    fault
        .execute_batch(
            "CREATE TRIGGER miss BEFORE INSERT ON control_children WHEN NEW.native_id=2
                         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .expect("fault");
    let reply = report(
        action,
        Outcome::stopping(vec![complete(91, 1), complete(92, 2)]),
    );
    assert!(
        host.store
            .record_control(host.history, reply.clone())
            .is_err()
    );
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 0);
    assert_eq!(
        count(&db, "SELECT count(*) FROM bindings WHERE active=1"),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM outbox WHERE kind='stop' AND state='dispatching'"
        ),
        1
    );
    fault.execute_batch("DROP TRIGGER miss").expect("repair");
    assert_eq!(
        host.store.record_control(host.history, reply),
        Ok(Progress::Drained)
    );
}
