//! Keep one stream idle during sustained critical changes and high-rate
//! progress updates. Its reservation cannot grow with its unread history.

mod replay;

use crate::{RATE, TASKS, TICK, wait_until};
use ito_contracts::{Client, Host};
use ito_domain::TaskId;
use ito_ports::{
    acceptance::{EngineService, Receipt},
    store::StoreFailure,
    watch::{Filter, STATUS_ROWS, StatusKey, WatchStore},
};
use ito_runtime::Watch;
use std::{num::NonZeroU16, thread, time::Instant};

const UPDATES_PER_CHANGE: usize = 5;
const BATCH: u16 = 128;
const STREAMS: usize = 16;

fn capacity(host: &Host, expected_free: usize) {
    let budget = host.store.watch_capacity();
    let permits: Vec<_> = (0..expected_free)
        .map(|_| budget.subscription().expect("free subscription"))
        .collect();
    assert_eq!(budget.subscription().err(), Some(StoreFailure::Busy));
    drop(permits);
}

fn schedule(
    host: &Host,
    client: Client,
    tasks: &[TaskId],
    start: Instant,
    changes: usize,
) -> (Vec<Receipt>, Vec<u128>) {
    let mut receipts = Vec::with_capacity(changes);
    let mut latency = Vec::with_capacity(changes);
    for index in 0..changes {
        let due = wait_until(start, TICK * index as u32);
        let task = tasks[index % TASKS];
        let control_version =
            ito_domain::ControlVersion::new((1 + index / TASKS) as u64).expect("turn");
        let serial = (TASKS + index + 1) as u64;
        let request = if (index / TASKS).is_multiple_of(2) {
            client.pause(serial, task, control_version)
        } else {
            client.resume(serial, task, control_version)
        };
        receipts.push(host.service.submit(request).expect("fixed-rate intent"));
        latency.push(due.elapsed().as_nanos());
    }
    (receipts, latency)
}

pub(super) fn run(host: &Host, client: Client, trimmed: bool, smoke: bool) {
    let mut tasks = Vec::with_capacity(TASKS);
    let mut owners = Vec::with_capacity(TASKS);
    for serial in 1..=TASKS as u64 {
        let request = client.create(serial, serial, serial);
        let created = host.service.submit(request).expect("create");
        tasks.push(created.task);
        owners.push(StatusKey::from(&host.snapshot(client.scope, created.task)));
    }
    let watch = Watch::new(host.store.as_ref());
    let scope = client.scope;
    let mut view = watch
        .snapshot(scope, Filter::All)
        .expect("starting snapshot")
        .into_view(scope)
        .expect("replica");
    let mut stream = watch
        .subscribe(
            scope,
            view.cursor(),
            NonZeroU16::new(BATCH).expect("bounded"),
        )
        .expect("idle stream");
    capacity(host, STREAMS - 1);
    let changes = if smoke { 2 * RATE } else { 60 * RATE };
    let updates = changes * UPDATES_PER_CHANGE;
    // Model counters at the source. A paused subscriber never runs a
    // query or takes a queue slot for an intermediate update.
    let mut counters = [0; TASKS];
    let start = Instant::now();
    let (receipts, latency) = thread::scope(|scope| {
        let issuer = scope.spawn(|| schedule(host, client, &tasks, start, changes));
        let tick = TICK / UPDATES_PER_CHANGE as u32;
        for index in 0..updates {
            wait_until(start, tick * index as u32);
            counters[index % TASKS] = index;
        }
        wait_until(start, TICK * changes as u32);
        issuer.join().expect("fixed-rate intents")
    });
    let paused = start.elapsed();
    assert_eq!(stream.last_applied(), view.cursor());
    capacity(host, STREAMS - 1);
    let resume = Instant::now();
    let (peak, statuses) = if trimmed {
        replay::trim(host, &watch, client, &mut stream, &mut view);
        (0, 0)
    } else {
        // Both fixed-rate schedules finish on a whole round of tasks.
        // Check one bounded snapshot under the current intents and show
        // that all keys from before the changes have become stale.
        assert_eq!(changes % TASKS, 0);
        assert_eq!(updates % TASKS, 0);
        let original = &owners[TASKS - STATUS_ROWS..];
        let latest: Vec<_> = original
            .iter()
            .zip(&receipts[changes - STATUS_ROWS..])
            .map(|(&owner, receipt)| {
                assert_eq!(owner.task, receipt.task);
                StatusKey {
                    control_version: receipt.control_version,
                    revision: receipt.revision,
                    ..owner
                }
            })
            .collect();
        let visible = stream
            .visible_statuses(scope, &latest)
            .expect("current statuses");
        assert!(visible.iter().map(|row| row.key).eq(latest));
        assert_eq!(visible.len(), 64);
        for (status, index) in visible.iter().zip(updates - visible.len()..updates) {
            assert_eq!(status.key.task, tasks[index % TASKS]);
            assert_eq!(status.record.task, status.key.task);
            assert_eq!(status.record.revision, status.key.revision);
            assert_eq!(status.record.control_version, status.key.control_version);
            assert_eq!(counters[index % TASKS], index);
        }
        assert!(
            stream
                .visible_statuses(scope, original)
                .expect("stale statuses")
                .is_empty()
        );
        assert_eq!(stream.last_applied(), view.cursor());
        assert!(stream.latest_batch(scope).expect("authorized").is_none());
        (
            replay::retained(client, &receipts, &mut stream, &mut view),
            visible.len(),
        )
    };
    let resumed = resume.elapsed();
    stream.close();
    capacity(host, STREAMS);
    replay::verify(host, client, &watch, &view, &receipts);
    for (ordinal, elapsed) in latency.into_iter().enumerate() {
        println!("change {ordinal} {elapsed}");
    }
    println!(
        "watch {changes} {updates} {statuses} {peak} {} {} {}",
        u8::from(trimmed),
        paused.as_nanos(),
        resumed.as_nanos()
    );
}
