//! Keep one stream idle during sustained critical changes and high-rate
//! progress offers. Its reservation cannot grow with its unread history.

mod replay;

use crate::{RATE, TASKS, TICK, wait_until};
use ito_contracts::{Client, Host};
use ito_domain::TaskId;
use ito_ports::{
    acceptance::{EngineService, Receipt},
    store::StoreFailure,
    watch::{Filter, WatchStore},
};
use ito_runtime::{Watch, watch::Sample};
use std::{
    num::NonZeroU16,
    thread,
    time::{Duration, Instant},
};

const OFFERS_PER_CHANGE: usize = 5;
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
    for serial in 1..=TASKS as u64 {
        let request = client.create(serial, serial, serial);
        tasks.push(host.service.submit(request).expect("create").task);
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
    let offers = changes * OFFERS_PER_CHANGE;
    let start = Instant::now();
    let (receipts, latency) = thread::scope(|scope| {
        let issuer = scope.spawn(|| schedule(host, client, &tasks, start, changes));
        let tick = TICK / OFFERS_PER_CHANGE as u32;
        for index in 0..offers {
            wait_until(start, tick * index as u32);
            let sample = Sample {
                task: tasks[index % TASKS],
                bytes_per_second: index as u64,
                peers: 1,
            };
            stream.offer(client.scope, sample).expect("progress");
        }
        wait_until(start, TICK * changes as u32);
        issuer.join().expect("fixed-rate intents")
    });
    let paused = start.elapsed();
    assert_eq!(stream.last_applied(), view.cursor());
    capacity(host, STREAMS - 1);
    let resume = Instant::now();
    let (peak, samples) = if trimmed {
        replay::trim(host, &watch, client, &mut stream, &mut view);
        (0, 0)
    } else {
        let samples = stream.samples(scope, paused).expect("coalesced progress");
        assert_eq!(samples.len(), 64);
        for (sample, index) in samples.iter().zip(offers - samples.len()..offers) {
            assert_eq!(sample.task, tasks[index % TASKS]);
            assert_eq!(sample.bytes_per_second, index as u64);
        }
        assert!(
            stream
                .samples(scope, paused + Duration::from_millis(1))
                .expect("coalescing")
                .is_empty()
        );
        (
            replay::retained(client, &receipts, &mut stream, &mut view),
            samples.len(),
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
        "watch {changes} {offers} {samples} {peak} {} {} {}",
        u8::from(trimmed),
        paused.as_nanos(),
        resumed.as_nanos()
    );
}
