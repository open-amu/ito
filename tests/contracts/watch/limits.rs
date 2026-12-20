//! Saturated view slots and slow consumers must not retain capacity or block urgent commands.

use super::*;

#[test]
fn a_fifth_unacknowledged_batch_disconnects_and_replay_starts_at_the_last_ack() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let mut local = view(&watch, client);
    let mut slow = watch.subscribe(scope, local.cursor(), ONE).expect("slow");
    let first = create(&host, client, 1);
    let batch = slow.next_batch(scope, NOW).expect("scan").expect("first");
    local.apply(batch).expect("apply first");
    slow.acknowledge(scope, local.cursor()).expect("saved");
    slow.acknowledge(scope, local.cursor()).expect("duplicate");
    let mut last = local.cursor();
    for request in 2..=5 {
        create(&host, client, request);
        last = slow
            .next_batch(scope, NOW)
            .expect("scan")
            .expect("pending")
            .cursor();
    }
    assert!(slow.next_batch(scope, NOW).expect("unchanged").is_none());
    assert_eq!(
        slow.acknowledge(scope, last),
        Err(Storage(StoreFailure::StalePlan))
    );
    assert_eq!(slow.last_applied(), local.cursor());

    let removed = host
        .service
        .submit(client.remove(6, first.task, first.control_version))
        .expect("urgent command despite backlog");
    assert_eq!(
        slow.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::QuotaExceeded))
    );
    assert_eq!(
        slow.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::Closed))
    );
    assert_eq!(slow.last_applied(), local.cursor());
    let mut replay = watch
        .subscribe(scope, slow.last_applied(), ALL)
        .expect("resume");
    let batch = replay
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("five changes");
    assert_eq!(batch.changes().len(), 5);
    assert_eq!(batch.cursor().scanned(), removed.sequence.get());
    local.apply(batch).expect("catch up");
    replay
        .acknowledge(scope, local.cursor())
        .expect("acknowledge");
    assert_eq!(local, view(&watch, client));
    assert_eq!(local.rows()[0].desired, Desired::Removed);
    assert_eq!(db.totals().events, 6);
}

#[test]
fn closing_cancelling_and_dropping_handles_returns_their_reservations() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    let second = Watch::new(host.store.as_ref());
    let snapshot = || watch.snapshot(scope, Filter::All);
    let mut views: Vec<_> = (0..4).map(|_| snapshot().expect("slot")).collect();
    assert_eq!(snapshot().err(), Some(Storage(StoreFailure::Busy)));
    assert_eq!(
        second.snapshot(scope, Filter::All).err(),
        Some(Storage(StoreFailure::Busy))
    );
    views[0].close();
    views[0].close();
    let replacement = snapshot().expect("reuse slot");
    assert_eq!(snapshot().err(), Some(Storage(StoreFailure::Busy)));
    assert_eq!(replacement.finish(scope).expect("empty"), cursor);
    drop(views);

    let subscribe = || watch.subscribe(scope, cursor, ONE);
    let mut streams: Vec<_> = (0..16).map(|_| subscribe().expect("slot")).collect();
    assert_eq!(subscribe().err(), Some(Storage(StoreFailure::Busy)));
    assert_eq!(
        second.subscribe(scope, cursor, ONE).err(),
        Some(Storage(StoreFailure::Busy))
    );
    streams[0].cancellation().cancel();
    assert_eq!(
        streams[0].next_batch(scope, Duration::MAX).err(),
        Some(Storage(StoreFailure::Closed))
    );
    let mut replacement = subscribe().expect("reuse cancelled slot");
    assert_eq!(subscribe().err(), Some(Storage(StoreFailure::Busy)));
    replacement.close();
    replacement.close();
    let _current = subscribe().expect("reuse closed slot");
    drop(streams);
    let _next = subscribe().expect("reuse dropped slots");
}

#[test]
fn a_multi_page_snapshot_retains_one_watermark_as_writes_continue_and_the_log_is_pruned() {
    use ito_ports::watch::{Retention, SCAN_ROWS};
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    let first = create(&host, client, 1);
    for request in 2..=4096 {
        create(&host, client, request);
    }
    let last = create(&host, client, 4097);
    let mut snapshot = watch.snapshot(scope, Filter::All).expect("all 4097 rows");
    let mut local = view(&watch, client);
    let head = snapshot.next_page(scope, ALL).expect("first page");
    assert_eq!(head.len(), 4096);
    assert_eq!(head[0].task, first.task);
    let removed = host
        .service
        .submit(client.remove(4098, last.task, last.control_version))
        .expect("remove between pages");
    let tail = snapshot.next_page(scope, ALL).expect("second page");
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].task, last.task);
    assert_eq!(tail[0].desired, Desired::Run);
    assert_eq!(tail[0].revision, last.revision);
    let position = snapshot.finish(scope).expect("all pages consumed");
    assert_eq!(position.scanned(), last.sequence.get());
    assert_eq!(position, local.cursor());
    let mut changes = watch.subscribe(scope, position, ONE).expect("resume");
    let batch = changes
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("suffix");
    assert_eq!(batch.changes().len(), 1);
    assert_eq!(batch.changes()[0].sequence, removed.sequence);
    local.apply(batch).expect("apply removal");
    assert_eq!(local.rows().len(), 4097);
    assert_eq!(local.rows()[4096].desired, Desired::Removed);
    assert_eq!(local, view(&watch, client));
    let small = watch
        .snapshot(scope, Filter::Task(first.task))
        .expect("narrow")
        .into_view(scope)
        .expect("one row");
    assert_eq!(small.rows().len(), 1);
    let mut stream = watch.subscribe(scope, cursor, ALL).expect("wide scan");
    let page = stream.next_batch(scope, NOW).expect("scan").expect("rows");
    assert_eq!(page.changes().len(), usize::from(SCAN_ROWS));
    assert_eq!(page.cursor().scanned(), u64::from(SCAN_ROWS));
    let policy = Retention {
        seconds: 0,
        bytes: 0,
    };
    let mut previous = 0;
    loop {
        let pass = watch.prune(host.history, policy).expect("bounded");
        let advance = pass.retained_after - previous;
        assert!(advance <= u64::from(SCAN_ROWS));
        if !pass.more {
            assert_eq!(pass.retained_after, small.cursor().scanned());
            break;
        }
        assert_eq!(advance, u64::from(SCAN_ROWS));
        previous = pass.retained_after;
    }
    assert_eq!(db.totals().events, 0);
    assert_eq!(db.totals().receipts, 4098);
    assert_eq!(local, view(&watch, client));
}
