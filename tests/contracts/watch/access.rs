//! A materialized page, pending acknowledgment or callback never outlives its authorization.

use super::*;
use ito_runtime::watch::Sample;

#[test]
fn revocation_disarms_pages_acknowledgments_queued_samples_and_reconnects() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("stream");
    let mut pending = watch.subscribe(scope, cursor, ONE).expect("consumer");
    let mut progress = watch.subscribe(scope, cursor, ONE).expect("progress");
    let first = create(&host, client, 1);
    create(&host, client, 2);
    let mut snapshot = watch.snapshot(scope, Filter::All).expect("view");
    snapshot.next_page(scope, ONE).expect("first page");
    let outstanding = pending
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("batch")
        .cursor();
    progress
        .offer(
            scope,
            Sample {
                task: first.task,
                bytes_per_second: 1,
                peers: 1,
            },
        )
        .expect("offer");
    host.store.revoke(scope.principal).expect("revoke");

    let denied = Storage(StoreFailure::Unauthorized);
    assert_eq!(stream.next_batch(scope, NOW).err(), Some(denied));
    assert_eq!(
        stream.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::Closed))
    );
    assert_eq!(snapshot.next_page(scope, ONE), Err(denied));
    assert_eq!(pending.acknowledge(scope, outstanding), Err(denied));
    assert_eq!(pending.last_applied(), cursor);
    assert_eq!(progress.samples(scope, NOW), Err(denied));
    assert_eq!(watch.subscribe(scope, cursor, ONE).err(), Some(denied));
    assert_eq!(watch.snapshot(scope, Filter::All).err(), Some(denied));
    let replacement = host.client(1);
    assert_ne!(replacement.scope.authorization, scope.authorization);
    assert_eq!(
        watch.subscribe(replacement.scope, cursor, ONE).err(),
        Some(denied)
    );
    assert_eq!(view(&watch, replacement).rows().len(), 2);
}

#[test]
fn a_cursor_and_partially_consumed_snapshot_cannot_cross_principals() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let other = host.client(2);
    let watch = Watch::new(host.store.as_ref());
    create(&host, client, 1);
    create(&host, client, 2);
    let mut snapshot = watch.snapshot(scope, Filter::All).expect("view");
    snapshot.next_page(scope, ONE).expect("first");
    let denied = Storage(StoreFailure::Unauthorized);
    assert_eq!(snapshot.next_page(other.scope, ONE), Err(denied));
    let cursor = view(&watch, client).cursor();
    assert_eq!(
        watch.subscribe(other.scope, cursor, ONE).err(),
        Some(denied)
    );
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("stream");
    assert_eq!(stream.next_batch(other.scope, NOW).err(), Some(denied));
    assert_eq!(stream.last_applied(), cursor);
}

#[test]
fn activating_a_backup_invalidates_even_a_cursor_below_the_restored_watermark() {
    let (_db, host, client) = setup();
    let first = create(&host, client, 1);
    let cursor = view(&Watch::new(host.store.as_ref()), client).cursor();
    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    let restored = backup.restore();
    let fresh = restored.client(1);
    let watch = Watch::new(restored.store.as_ref());
    let wrong_history = Storage(StoreFailure::WrongEpoch);
    for grant in [client.scope, fresh.scope] {
        assert_eq!(
            watch.subscribe(grant, cursor, ONE).err(),
            Some(wrong_history)
        );
    }
    let local = view(&watch, fresh);
    assert_eq!(local.rows()[0].task, first.task);
    assert!(local.rows()[0].frozen);
    assert!(local.cursor().scanned() > cursor.scanned());
}

#[test]
fn incomplete_expired_and_clock_reversed_snapshots_never_yield_a_cursor() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    create(&host, client, 1);
    create(&host, client, 2);
    let snapshot = || watch.snapshot(scope, Filter::All).expect("snapshot");
    let expired = Storage(StoreFailure::CursorExpired);
    let mut partial = snapshot();
    partial.next_page(scope, ONE).expect("first");
    assert_eq!(partial.finish(scope), Err(expired));

    let mut late = snapshot();
    let mut complete = snapshot();
    complete.next_page(scope, ALL).expect("all");
    db.advance(29);
    late.next_page(scope, ONE).expect("still current");
    db.advance(1);
    assert_eq!(late.next_page(scope, ONE), Err(expired));
    assert_eq!(complete.finish(scope), Err(expired));

    let mut reversed = snapshot();
    db.rewind(1);
    assert_eq!(
        reversed.next_page(scope, ONE),
        Err(Storage(StoreFailure::ClockRegression))
    );
    db.advance(1);
    assert_eq!(
        reversed.next_page(scope, ONE),
        Err(Storage(StoreFailure::Closed))
    );
}
