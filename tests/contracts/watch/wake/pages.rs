//! Each partition is a real SQLite read. Change the history after the
//! transaction ends but before its rows return to the caller.

use super::*;
use ito_ports::{
    acceptance::{AcceptanceStore, Admission},
    watch::{SNAPSHOTS, TaskRange},
};
use std::collections::VecDeque;

type AfterPage = Box<dyn FnOnce(&WaitProbe, &SnapshotRows, Option<TaskId>) + Send>;

#[derive(Default)]
pub(super) struct Pages(Mutex<VecDeque<AfterPage>>);

impl Pages {
    fn after(
        &self,
        action: impl FnOnce(&WaitProbe, &SnapshotRows, Option<TaskId>) + Send + 'static,
    ) {
        self.0.lock().expect("pages").push_back(Box::new(action));
    }

    pub(super) fn read(&self, probe: &WaitProbe, page: &SnapshotRows, next: Option<TaskId>) {
        let action = self.0.lock().expect("pages").pop_front();
        if let Some(action) = action {
            action(probe, page, next);
        }
    }
}

fn paged(host: Host, client: Client) -> (Arc<WaitProbe>, Arc<Pages>) {
    let pages = Arc::new(Pages::default());
    let probe = WaitProbe::new(host, client, AtWait::Pages(pages.clone()));
    (Arc::new(probe), pages)
}

#[test]
fn the_final_page_includes_a_late_creation_below_the_split_and_an_earlier_edit_exactly_once() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let other = host.client(2);
    let first = create(&host, client, 1);
    let held = client.create(2, 2, 2);
    let Admission::Create { task: late, .. } =
        host.store.prepare(held.clone()).expect("reserve ID")
    else {
        panic!("new creation");
    };
    let tail = create(&host, client, 3);
    assert!(first.task.get() < late.get() && late.get() < tail.task.get());
    let (probe, pages) = paged(host, client);
    pages.after(move |probe, page, next| {
        assert_eq!(page.high_water, tail.sequence.get());
        assert_eq!(page.rows[0].task, first.task);
        assert_eq!(next, Some(tail.task));
        let service = &probe.host.service;
        assert_eq!(service.submit(held).expect("late creation").task, late);
        service
            .submit(client.pause(4, first.task, first.control_version))
            .expect("edit first");
        let paused = service
            .submit(client.pause(5, tail.task, tail.control_version))
            .expect("pause");
        service
            .submit(client.resume(6, tail.task, paused.control_version))
            .expect("resume");
        create(&probe.host, other, 7);
    });
    pages.after(move |probe, page, next| {
        assert_eq!(next, None);
        assert_eq!(page.rows[0].task, tail.task);
        assert_eq!(page.rows[0].revision.get(), tail.revision.get() + 2);
        assert_eq!(page.high_water, page.rows[0].sequence.get() + 1);
        let later = create(&probe.host, client, 8);
        assert_eq!(later.sequence.get(), page.high_water + 1);
    });

    let mut start =
        Watch::reserve_shared(probe.clone(), Arc::default(), scope, Filter::All).expect("reserve");
    let (rows, mut stream) = start
        .snapshot(scope, |row| row, |row| row)
        .expect("combine");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    let latest = view(&Watch::new(&probe.host.store), client);
    assert_eq!(latest.rows().len(), 4);
    assert_eq!(rows.as_slice(), &latest.rows()[..3]);
    assert_eq!(rows[0].desired, Desired::Paused);
    assert_eq!(rows[1].task, late);
    assert_eq!(rows[2].desired, Desired::Run);
    assert_eq!(
        stream.last_applied().scanned() + 1,
        latest.cursor().scanned()
    );
    let change = stream
        .next_batch(scope, NOW)
        .expect("poll")
        .expect("later creation");
    assert_eq!(change.changes(), &latest.rows()[3..]);
    assert_eq!(change.cursor(), latest.cursor());
    stream.acknowledge(scope, latest.cursor()).expect("apply");
    assert!(
        stream
            .next_batch(scope, NOW)
            .expect("no duplicate")
            .is_none()
    );
    let totals = db.totals();
    assert_eq!((totals.tasks, totals.claims, totals.executions), (5, 5, 5));
    assert_eq!(
        (totals.events, totals.operations, totals.receipts),
        (8, 8, 8)
    );
}

#[test]
fn a_range_expires_thirty_seconds_after_the_first_page_even_if_the_last_is_fresh() {
    let db = Arc::new(Database::temporary());
    let host = db.create();
    let client = host.client(1);
    let scope = client.scope;
    create(&host, client, 1);
    let first = create(&host, client, 2);
    let second = create(&host, client, 3);
    let excluded = create(&host, client, 4);
    let range = TaskRange::new(Some(first.task), Some(excluded.task)).expect("middle");
    let filter = Filter::Range(range);
    let (probe, pages) = paged(host, client);
    let mut start =
        Watch::reserve_shared(probe.clone(), Arc::default(), scope, filter).expect("reserve");
    let advance = |seconds| {
        let clock = db.clone();
        pages.after(move |_, page, next| {
            assert_eq!(page.rows[0].task, first.task);
            assert_eq!(next, Some(second.task));
            clock.advance(seconds);
        });
    };
    advance(30);
    assert_eq!(
        start.snapshot(scope, |row| row, |row| row).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    all_credits_returned(&probe);
    advance(29);
    let (rows, mut stream) = start
        .snapshot(scope, |row| row, |row| row)
        .expect("within deadline");
    db.advance(1);
    assert_eq!(
        rows.finish(scope, &mut stream).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    all_credits_returned(&probe);
    let mut start = stream.rebuild().expect("preserve original filter");
    let (rows, mut stream) = start
        .snapshot(scope, |row| row, |row| row)
        .expect("fresh range");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    let expected = Watch::new(&*probe.host.store)
        .snapshot(scope, filter)
        .expect("same range")
        .into_view(scope)
        .expect("current");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows, expected.rows());
    assert_eq!(stream.last_applied(), expected.cursor());
    assert_eq!(stream.last_applied().scanned(), excluded.sequence.get());
    all_credits_returned(&probe);
}

fn all_credits_returned(probe: &WaitProbe) {
    let capacity = probe.watch_capacity();
    let _credits = (0..SNAPSHOTS)
        .map(|_| capacity.snapshot().expect("temporary credit returned"))
        .collect::<Vec<_>>();
    assert_eq!(capacity.snapshot().err(), Some(StoreFailure::Busy));
}

#[test]
fn an_expired_suffix_and_busy_final_check_each_restart_the_whole_build_in_place() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let first = create(&host, client, 1);
    create(&host, client, 2);
    let (probe, pages) = paged(host, client);
    let mut start =
        Watch::reserve_shared(probe.clone(), Arc::default(), scope, Filter::All).expect("reserve");
    pages.after(move |probe, page, _| {
        let host = &probe.host;
        let edit = host
            .service
            .submit(client.pause(3, first.task, first.control_version))
            .expect("edit");
        let pruned = host
            .store
            .prune(
                host.history,
                Retention {
                    seconds: 0,
                    bytes: 0,
                },
            )
            .expect("prune");
        assert_eq!(pruned.retained_after, edit.sequence.get());
        assert!(pruned.retained_after > page.high_water);
    });
    assert_eq!(
        start.snapshot(scope, |row| row, |row| row).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    all_credits_returned(&probe);
    pages.after(|probe, page, _| {
        assert_eq!(page.rows[0].desired, Desired::Paused);
        probe.busy.store(true, Ordering::Relaxed);
    });
    assert_eq!(
        start.snapshot(scope, |row| row, |row| row).err(),
        Some(Storage(StoreFailure::Busy))
    );
    all_credits_returned(&probe);
    let last = create(&probe.host, client, 4);
    let before = db.totals();
    let (rows, mut stream) = start.snapshot(scope, |row| row, |row| row).expect("fresh");
    let rows = rows.finish(scope, &mut stream).expect("deliver");
    assert_eq!(rows, view(&Watch::new(&probe.host.store), client).rows());
    assert_eq!(rows.len(), 3);
    assert_eq!(stream.last_applied().scanned(), last.sequence.get());
    assert!(stream.next_batch(scope, NOW).expect("caught up").is_none());
    assert_eq!(db.totals(), before);
    all_credits_returned(&probe);
}

#[test]
fn cancellation_shutdown_or_revocation_during_the_final_page_withholds_the_entire_list() {
    enum Stop {
        Cancel,
        Close,
        Revoke,
    }
    for stop in [Stop::Cancel, Stop::Close, Stop::Revoke] {
        let (db, host, client) = setup();
        let scope = client.scope;
        create(&host, client, 1);
        create(&host, client, 2);
        let before = db.totals();
        let (probe, pages) = paged(host, client);
        let closing = Arc::new(AtomicBool::new(false));
        let mut start = Watch::reserve_shared(probe.clone(), closing.clone(), scope, Filter::All)
            .expect("reserve");
        let expected = match stop {
            Stop::Cancel | Stop::Close => StoreFailure::Closed,
            Stop::Revoke => StoreFailure::Unauthorized,
        };
        let signal = Arc::new(start.cancellation());
        let weak = Arc::downgrade(&signal);
        pages.after(|_, _, next| assert!(next.is_some()));
        pages.after(move |probe, _, next| {
            assert_eq!(next, None);
            match stop {
                Stop::Cancel => weak.upgrade().expect("caller").cancel(),
                Stop::Close => closing.store(true, Ordering::Release),
                Stop::Revoke => probe.host.store.revoke(scope.principal).expect("revoke"),
            }
        });
        for _ in 0..2 {
            assert_eq!(
                start.snapshot(scope, |row| row, |row| row).err(),
                Some(Storage(expected))
            );
            all_credits_returned(&probe);
        }
        assert_eq!(db.totals(), before);
    }
}

#[test]
fn cancellation_between_build_and_delivery_returns_the_last_slot_before_drop() {
    for shutdown in [false, true] {
        let (_db, host, client) = setup();
        let scope = client.scope;
        create(&host, client, 1);
        let (probe, _) = paged(host, client);
        let capacity = probe.watch_capacity();
        let _held = (0..15)
            .map(|_| capacity.subscription().expect("hold"))
            .collect::<Vec<_>>();
        let closing = Arc::new(AtomicBool::new(false));
        let mut start = Watch::reserve_shared(probe.clone(), closing.clone(), scope, Filter::All)
            .expect("reserve last");
        let (rows, mut stream) = start.snapshot(scope, |row| row, |row| row).expect("built");
        let before = stream.last_applied();
        assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
        if shutdown {
            closing.store(true, Ordering::Release);
        } else {
            start.cancellation().cancel();
            start.cancellation().cancel();
        }
        assert_eq!(
            rows.finish(scope, &mut stream).err(),
            Some(Storage(StoreFailure::Closed))
        );
        all_credits_returned(&probe);
        let _last = capacity.subscription().expect("return on failed delivery");
        assert_eq!(stream.last_applied(), before);
        assert_eq!(stream.rebuild().err(), Some(Storage(StoreFailure::Closed)));
        assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    }
}
