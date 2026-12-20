//! Retention changes the replay boundary, never the next sequence or the acceptance history.

use super::*;
use ito_ports::watch::{EVENT_BYTES, Retention, WatchStore};
use rusqlite::Connection;

#[test]
fn byte_retention_rejects_a_lagging_cursor_but_keeps_an_exact_boundary_and_every_receipt() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let expired = view(&watch, client).cursor();
    let first = create(&host, client, 1);
    let mut at_boundary = view(&watch, client);
    let second = create(&host, client, 2);
    let third = create(&host, client, 3);
    let before = view(&watch, client);
    let policy = Retention {
        seconds: u64::MAX,
        bytes: EVENT_BYTES * 3 - 1,
    };
    let pruned = watch.prune(host.history, policy).expect("bounded pass");
    assert_eq!(pruned.retained_after, first.sequence.get());
    assert!(!pruned.more);
    assert_eq!(
        watch.prune(host.history, policy).expect("idempotent"),
        pruned
    );
    assert_eq!(db.totals().events, 2);
    assert_eq!(db.totals().receipts, 3);
    assert_eq!(host.service.submit(client.create(1, 1, 1)), Ok(first));
    assert_eq!(
        watch.subscribe(scope, expired, ONE).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    let mut stream = watch
        .subscribe(scope, at_boundary.cursor(), ALL)
        .expect("at boundary");
    let suffix = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("suffix");
    assert_eq!(suffix.changes()[0].task, second.task);
    assert_eq!(suffix.changes()[1].task, third.task);
    at_boundary.apply(suffix).expect("apply");
    assert_eq!(at_boundary, before);
    assert_eq!(view(&watch, client), before);
}

#[test]
fn age_retention_expires_at_the_deadline_without_resetting_a_fully_pruned_log() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let first = create(&host, client, 1);
    let mut snapshot = watch.snapshot(scope, Filter::All).expect("snapshot");
    let mut stream = watch
        .subscribe(scope, view(&watch, client).cursor(), ALL)
        .expect("stream");
    db.advance(2);
    let second = create(&host, client, 2);
    let policy = Retention {
        seconds: 3,
        bytes: u64::MAX,
    };
    assert_eq!(
        watch
            .prune(host.history, policy)
            .expect("young")
            .retained_after,
        0
    );
    db.advance(1);
    assert_eq!(
        watch
            .prune(host.history, policy)
            .expect("deadline")
            .retained_after,
        first.sequence.get()
    );
    db.advance(2);
    assert_eq!(
        watch
            .prune(host.history, policy)
            .expect("all")
            .retained_after,
        second.sequence.get()
    );
    assert_eq!(db.totals().events, 0);
    assert_eq!(
        snapshot.next_page(scope, ALL),
        Err(Storage(StoreFailure::CursorExpired))
    );
    assert_eq!(
        stream.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    let complete = view(&watch, client);
    assert_eq!(complete.cursor().scanned(), second.sequence.get());
    assert_eq!(complete.rows().len(), 2);
    let next = create(&host, client, 3);
    assert_eq!(next.sequence.get(), second.sequence.get() + 1);
    let mut replay = watch
        .subscribe(scope, complete.cursor(), ALL)
        .expect("new cursor");
    let change = replay.next_batch(scope, NOW).expect("scan").expect("new");
    assert_eq!(change.changes()[0].sequence, next.sequence);
}

#[test]
fn retention_does_not_skip_fresh_events_to_delete_a_later_backdated_one() {
    let (db, host, client) = setup();
    let watch = Watch::new(host.store.as_ref());
    create(&host, client, 1);
    db.advance(4);
    create(&host, client, 2);
    db.rewind(4);
    create(&host, client, 3);
    db.advance(5);
    let policy = Retention {
        seconds: 3,
        bytes: u64::MAX,
    };
    assert_eq!(
        watch
            .prune(host.history, policy)
            .expect("prefix")
            .retained_after,
        1
    );
    assert_eq!(db.totals().events, 2);
    db.advance(2);
    assert_eq!(
        watch
            .prune(host.history, policy)
            .expect("rest")
            .retained_after,
        3
    );
    assert_eq!(db.totals().events, 0);
}

#[test]
fn a_failed_prune_rolls_back_both_the_events_and_the_boundary() {
    let (db, host, client) = setup();
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    create(&host, client, 1);
    create(&host, client, 2);
    let fault = Connection::open(db.path()).expect("fault injection");
    fault
        .execute_batch(
            "CREATE TRIGGER fail_second BEFORE DELETE ON events WHEN OLD.seq=2
         BEGIN SELECT RAISE(ABORT,'retention failure'); END;",
        )
        .expect("failure");
    assert!(
        watch
            .prune(
                host.history,
                Retention {
                    seconds: 0,
                    bytes: 0
                }
            )
            .is_err()
    );
    fault
        .execute_batch("DROP TRIGGER fail_second;")
        .expect("repair");
    assert_eq!(db.totals().events, 2);
    let mut stream = watch
        .subscribe(client.scope, cursor, ALL)
        .expect("boundary unchanged");
    assert_eq!(
        stream
            .next_batch(client.scope, NOW)
            .expect("scan")
            .expect("events")
            .changes()
            .len(),
        2
    );
}

#[test]
fn a_missing_sequence_inside_the_retained_suffix_is_corruption_not_a_filtered_gap() {
    let (db, host, client) = setup();
    for request in 1..=3 {
        create(&host, client, request);
    }
    let fault = Connection::open(db.path()).expect("fault injection");
    fault
        .execute_batch("DELETE FROM events WHERE seq=2; UPDATE event_cursor SET retained_after=0;")
        .expect("simulate an interior hole");
    let result = host.store.scan(client.scope, Filter::All, 0, ALL);
    assert_eq!(result.err(), Some(StoreFailure::Corrupt));
    drop(fault);
    let mode = ito_sqlite::OpenMode::Existing {
        profile: host.history.profile,
        epoch: host.history.epoch,
    };
    host.close();
    assert!(matches!(
        SqliteStore::open(&db.path(), mode, ito_runtime::SystemClock),
        Err(ito_sqlite::StoreError::Corrupt)
    ));
}
