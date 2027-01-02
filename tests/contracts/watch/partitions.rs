//! Discovery splits a large history only at authorized IDs. Each independent
//! range retains its own replay position, including an initially empty tail.

use ito_contracts::Offline;
use ito_domain::TaskId;
use ito_ports::watch::{PAGE_ROWS, Projection, SNAPSHOT_ROWS, SNAPSHOTS, TaskRange, WatchStore};

use super::*;

#[test]
fn a_history_over_budget_can_be_discovered_without_guessing_ids_or_dropping_tombstones() {
    let (_db, host, client) = setup();
    let other = host.client(2);
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let maximum = u64::from(SNAPSHOT_ROWS);
    let mut visible = Vec::new();
    for request in 1..=maximum {
        visible.push(create(&host, client, request).task);
        if request == u64::from(PAGE_ROWS) {
            // This ID must never appear as either a row or a boundary.
            create(&host, other, maximum + 2);
        }
    }
    let first = visible[0];
    let original = host.snapshot(scope, first);
    host.service
        .submit(client.remove(maximum + 3, first, original.control_version()))
        .expect("remove");
    assert!(host.recovery(&Offline).release(first).expect("release"));
    let snapshot = host
        .store
        .snapshot(scope, Filter::All)
        .expect("last permitted row");
    assert!(snapshot.rows.capacity() * size_of::<Projection>() <= 1024 * 1024);
    drop(snapshot);
    let complete = view(&watch, client);
    assert_eq!(complete.rows().len(), usize::from(SNAPSHOT_ROWS));
    assert!(complete.rows()[0].released);
    let last = create(&host, client, maximum + 1);
    visible.push(last.task);
    assert_eq!(
        watch.snapshot(scope, Filter::All).err(),
        Some(Storage(StoreFailure::QuotaExceeded))
    );
    verify_combined_list(&host, client, complete.rows(), last);
    let mut start = None;
    let mut expected = visible.as_slice();
    loop {
        let shard = watch
            .partition(scope, start)
            .expect("discover")
            .into_view(scope)
            .expect("view");
        let count = expected.len().min(usize::from(PAGE_ROWS));
        let (here, remaining) = expected.split_at(count);
        let filter = shard.cursor().filter();
        let Filter::Range(range) = filter else {
            panic!("partition cursor must bind its own range")
        };
        assert_eq!(range.start().get(), start.map_or(1, TaskId::get));
        let end = range.end();
        assert_eq!(end, remaining.first().copied());
        assert_eq!(shard.cursor().scanned(), last.sequence.get());
        assert!(
            shard
                .rows()
                .iter()
                .map(|row| row.task)
                .eq(here.iter().copied())
        );
        if start.is_none() {
            assert!(shard.rows()[0].released);
        }
        let rebuilt = watch
            .snapshot(scope, filter)
            .expect("same range")
            .into_view(scope)
            .expect("rebuilt");
        assert_eq!(shard, rebuilt);
        if end.is_none() {
            break;
        }
        start = end;
        expected = remaining;
    }
}

fn verify_combined_list(host: &Host, client: Client, prefix: &[Projection], last: Receipt) {
    let scope = client.scope;
    let capacity = host.store.watch_capacity();
    let _others = (0..15)
        .map(|_| capacity.subscription().expect("other subscriber"))
        .collect::<Vec<_>>();
    let mut list =
        Watch::reserve_shared(host.store.clone(), Default::default(), scope, Filter::All)
            .expect("last subscription");
    let rent = || {
        let slots = (0..SNAPSHOTS)
            .map(|_| capacity.snapshot().expect("snapshot credit"))
            .collect::<Vec<_>>();
        assert_eq!(capacity.snapshot().err(), Some(StoreFailure::Busy));
        slots
    };
    let mut slots = rent();
    // Refuse before the first page, then after reaching the second credit.
    for _ in 0..2 {
        assert_eq!(
            list.snapshot(scope, |row| row, |row| row).err(),
            Some(Storage(StoreFailure::Busy))
        );
        assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
        drop(slots.pop().expect("release a credit"));
    }
    drop(slots);
    drop(rent());
    let (rows, mut stream) = list
        .snapshot(scope, |row| row, |row| row)
        .expect("all pages");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    assert_eq!(rows.len(), usize::from(SNAPSHOT_ROWS) + 1);
    assert_eq!(&rows[..prefix.len()], prefix);
    assert!(rows[0].released);
    assert_eq!(
        rows[prefix.len()],
        Projection::from_task(&host.snapshot(scope, last.task), last.sequence)
    );
    assert_eq!(stream.last_applied().scanned(), last.sequence.get());
    assert_eq!(stream.last_applied().filter(), Filter::All);
    let _returned = rent();
    assert!(stream.next_batch(scope, NOW).expect("caught up").is_none());
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    drop(stream);
    let _returned = capacity.subscription().expect("stream released");
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
}

#[test]
fn adjacent_ranges_only_replay_their_own_changes_and_an_empty_tail_tracks_future_ids() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let first = create(&host, client, 1);
    let boundary = TaskId::new(first.task.get() + 1).expect("next ID");
    let mut head = watch
        .snapshot(
            scope,
            Filter::Range(TaskRange::new(None, Some(boundary)).expect("bounded head")),
        )
        .expect("head")
        .into_view(scope)
        .expect("head view");
    let paused = host
        .service
        .submit(client.pause(2, first.task, first.control_version))
        .expect("pause between independent snapshots");
    let mut tail = watch
        .partition(scope, Some(boundary))
        .expect("tail")
        .into_view(scope)
        .expect("tail view");
    assert!(tail.rows().is_empty());
    assert_eq!(head.cursor().scanned(), first.sequence.get());
    assert_eq!(tail.cursor().scanned(), paused.sequence.get());
    let last = create(&host, client, 3);
    assert_eq!(last.task, boundary);
    let mut left = watch.subscribe(scope, head.cursor(), ALL).expect("left");
    let mut right = watch.subscribe(scope, tail.cursor(), ALL).expect("right");
    let pause = left.next_batch(scope, NOW).expect("scan").expect("pause");
    let insert = right.next_batch(scope, NOW).expect("scan").expect("create");
    assert_eq!(pause.changes().len(), 1);
    assert_eq!(pause.changes()[0].task, first.task);
    assert_eq!(insert.changes().len(), 1);
    assert_eq!(insert.changes()[0].task, boundary);
    assert_eq!(tail.apply(pause), Err(Storage(StoreFailure::CursorExpired)));
    assert!(tail.rows().is_empty());
    assert_eq!(tail.cursor().scanned(), paused.sequence.get());
    head.apply(pause).expect("valid head");
    tail.apply(insert).expect("valid tail");
    for local in [head, tail] {
        assert_eq!(local.cursor().scanned(), last.sequence.get());
        let rebuilt = watch
            .snapshot(scope, local.cursor().filter())
            .expect("same range")
            .into_view(scope)
            .expect("fresh");
        assert_eq!(local, rebuilt);
    }
}

#[test]
fn an_empty_or_reversed_interval_cannot_repeat_a_partition() {
    let first = TaskId::new(1).expect("first");
    let last = TaskId::new(u64::MAX).expect("last");
    for start in [None, Some(first), Some(last)] {
        assert!(TaskRange::new(start, Some(first)).is_none());
    }
    assert_eq!(
        TaskRange::new(None, None),
        TaskRange::new(Some(first), None)
    );
    let tail = Filter::Range(TaskRange::new(Some(last), None).expect("unbounded"));
    assert!(tail.includes(last));
    assert!(!tail.includes(first));
}

#[test]
fn revocation_cuts_off_partition_discovery_and_replay() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    create(&host, client, 1);
    let last = create(&host, client, 2);
    let mut snapshot = watch.partition(scope, None).expect("partition");
    snapshot.next_page(scope, ONE).expect("first");
    let cursor = watch
        .partition(scope, None)
        .expect("partition")
        .into_view(scope)
        .expect("view")
        .cursor();
    host.store.revoke(scope.principal).expect("revoke");
    let denied = Storage(StoreFailure::Unauthorized);
    assert_eq!(snapshot.next_page(scope, ONE), Err(denied));
    assert_eq!(watch.subscribe(scope, cursor, ONE).err(), Some(denied));
    assert_eq!(watch.partition(scope, Some(last.task)).err(), Some(denied));
}

#[test]
fn a_list_rebuild_keeps_its_slot_through_expiration_until_cancelled() {
    use ito_ports::watch::Retention;
    let (_db, host, client) = setup();
    let scope = client.scope;
    let capacity = host.store.watch_capacity();
    let _busy = (0..15)
        .map(|_| capacity.subscription().expect("reserved"))
        .collect::<Vec<_>>();
    let mut list =
        Watch::reserve_shared(host.store.clone(), Default::default(), scope, Filter::All)
            .expect("last slot");
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    let cancellation = list.cancellation();
    let (rows, mut stream) = list
        .snapshot(scope, |entry| entry, |row| row)
        .expect("start");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    assert!(rows.is_empty());
    let first = create(&host, client, 1);
    let watch = Watch::new(&*host.store);
    watch
        .prune(
            host.history,
            Retention {
                seconds: 0,
                bytes: 0,
            },
        )
        .expect("prune");
    assert_eq!(
        stream.poll_batch(scope, NOW),
        Err(Storage(StoreFailure::CursorExpired))
    );
    let mut list = stream.rebuild().expect("rebuild");
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    let (rows, mut stream) = list
        .snapshot(scope, |entry| entry, |row| row)
        .expect("fresh");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sequence, first.sequence);
    assert_eq!(stream.last_applied().scanned(), first.sequence.get());
    cancellation.cancel();
    assert_eq!(
        stream.poll_batch(scope, NOW),
        Err(Storage(StoreFailure::Closed))
    );
    assert!(capacity.subscription().is_ok());
}

#[test]
fn a_rebuild_respects_the_original_scan_limit_and_reserves_the_list_until_delivery() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(&*host.store);
    let initial = view(&watch, client);
    let mut stream = watch
        .subscribe(scope, initial.cursor(), ONE)
        .expect("stream");
    let capacity = host.store.watch_capacity();
    let mut start = stream.rebuild().expect("reserve");
    let _other = (1..SNAPSHOTS)
        .map(|_| capacity.snapshot().expect("credit"))
        .collect::<Vec<_>>();
    let (rows, mut stream) = start.snapshot(scope, |row| row, |row| row).expect("list");
    let retained = capacity.snapshot().err();
    drop(rows);
    assert!(capacity.snapshot().is_ok());
    let first = create(&host, client, 1);
    create(&host, client, 2);
    let batch = stream.next_batch(scope, NOW).expect("scan").expect("row");
    assert_eq!(
        (retained, batch.changes().len()),
        (Some(StoreFailure::Busy), 1)
    );
    assert_eq!(batch.changes()[0].sequence, first.sequence);
}
