//! Fixed arrival uses four bounded FIFO lanes. A given task always stays
//! on one lane so all 100 Hz inputs can use valid control versions.

use crate::{
    RATE, RECORDS, SLOTS, TASKS, TICK,
    endpoint::Endpoint,
    motion::{Arrival, Motion},
    subscriber::{Notifications, Readers},
    wait_until,
};
use ito_contracts::{Client, Host};
use ito_fs::Root;
use ito_ports::acceptance::EngineService;
use std::{
    sync::mpsc::{TrySendError, sync_channel},
    thread,
    time::Instant,
};

const LANES: usize = 4;

pub(super) fn run(host: &mut Host, client: Client, real: bool, smoke: bool) {
    let active = if real { SLOTS } else { TASKS };
    let total = if smoke { active } else { RECORDS };
    let offered = if smoke { 2 * RATE } else { 600 * RATE };
    let directory = tempfile::tempdir().expect("managed directory");
    let root = Root::register(directory.path(), host.history.profile).expect("root");
    let mut lanes: [Vec<Endpoint>; LANES] = std::array::from_fn(|_| Vec::new());
    for index in 0..active {
        let serial = (index + 1) as u64;
        let endpoint = if real {
            Endpoint::physical(host, client, serial, &root)
        } else {
            Endpoint::contract(host, client, serial)
        };
        lanes[index % LANES].push(endpoint);
    }
    for index in active..total {
        let serial = (index + 1) as u64;
        host.service
            .submit(client.create(serial, serial, serial))
            .expect("cold record");
    }
    let (live, mut motions, notifications) = schedule(host, client, lanes, offered);
    assert_eq!(live.len(), active);
    motions.sort_unstable_by_key(|motion| motion.ordinal);
    assert_eq!(motions.len(), offered);
    let stops: Vec<_> = live
        .into_iter()
        .enumerate()
        .map(|(ordinal, endpoint)| endpoint.stop(host, client, 300_000 + ordinal as u64, &root))
        .collect();
    root.close();
    // No stdout backpressure is possible during the measured interval.
    for (ordinal, motion) in motions.into_iter().enumerate() {
        assert_eq!(ordinal, motion.ordinal);
        motion.emit(&notifications);
    }
    for duration in stops {
        println!("stop {duration}");
    }
    let (events, slow) = notifications.counts();
    println!("complete {total} {active} {offered} {events} {slow}");
}

fn schedule(
    host: &Host,
    client: Client,
    lanes: [Vec<Endpoint>; LANES],
    offered: usize,
) -> (Vec<Endpoint>, Vec<Motion>, Notifications) {
    let watch = ito_runtime::Watch::new(host.store.as_ref());
    let active = lanes.iter().map(Vec::len).sum();
    let readers = Readers::open(&watch, client, active);
    thread::scope(|scope| {
        let (done, completion) = sync_channel::<()>(0);
        let observer = scope.spawn(move || readers.observe(completion, offered));
        let mut senders = Vec::new();
        let mut workers = Vec::new();
        // The producer owns four queues of 16 offers. Dropping all senders
        // stops admission and drains each worker before closing subscriptions.
        for mut group in lanes {
            let (send, receive) = sync_channel::<Arrival>(16);
            senders.push(send);
            workers.push(scope.spawn(move || {
                let mut completed = Vec::with_capacity(offered / LANES);
                for arrival in receive {
                    let index = (arrival.ordinal % active) / LANES;
                    completed.push(arrival.submit(host, client, &mut group[index]));
                }
                (group, completed)
            }));
        }
        let started = Instant::now();
        let mut motions = Vec::with_capacity(offered);
        for ordinal in 0..offered {
            let due = wait_until(started, TICK * ordinal as u32);
            let item = Arrival { ordinal, due };
            // Round-robin the endpoints even when the lanes have unequal sizes.
            let slot = ordinal % active;
            match senders[slot % LANES].try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(item)) => motions.push(item.rejected()),
                Err(TrySendError::Disconnected(_)) => panic!("control worker lost"),
            }
        }
        wait_until(started, TICK * offered as u32);
        drop(senders);
        let mut live = Vec::with_capacity(active);
        for worker in workers {
            let (group, completed) = worker.join().expect("command worker");
            live.extend(group);
            motions.extend(completed);
        }
        drop(done);
        (live, motions, observer.join().expect("subscriber"))
    })
}
