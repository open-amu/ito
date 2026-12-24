//! Enqueued work and pending replies retain every ordinary slot until
//! the healthy writer has stopped. Bound both offered load and workers.

use super::Live;
use ito_ports::store::StoreFailure;
use ito_runtime::ServiceError;
use std::{sync::Barrier, thread, time::Instant};

pub(super) fn exercise(healthy: Live, smoke: bool) {
    let (limit, burst, workers) = if smoke { (56, 64, 4) } else { (960, 1024, 8) };
    let host = &healthy.trial.host;
    let mut backlog: Vec<Vec<_>> = (0..workers).map(|_| Vec::new()).collect();
    let mut denied = Vec::new();
    let start = Instant::now();
    for ordinal in 0..burst {
        let key = ordinal as u64 + 10;
        let request = healthy.trial.client.create(key, key, key);
        match host.service.enqueue(request) {
            Ok(work) => backlog[ordinal % workers].push(work),
            Err(ServiceError::Storage(StoreFailure::Busy)) => denied.push(request),
            Err(error) => panic!("unexpected import admission failure: {error}"),
        }
    }
    let peak = host.scheduler.usage().expect("saturated profile");
    assert_eq!(peak.messages, limit);
    assert_eq!(denied.len(), burst - limit);
    let pending = Barrier::new(workers + 1);
    let (stop, replies) = thread::scope(|scope| {
        let mut threads = Vec::with_capacity(workers);
        for mut queue in backlog {
            let advance = &pending;
            threads.push(scope.spawn(move || {
                let first = queue.pop().expect("nonempty worker").run();
                advance.wait();
                let mut replies = vec![first];
                replies.extend(queue.into_iter().map(|work| work.run()));
                replies
            }));
        }
        pending.wait();
        assert_eq!(host.scheduler.usage(), Ok(peak));
        let stop = healthy.stop();
        let replies = threads
            .into_iter()
            .flat_map(|worker| worker.join().expect("import"))
            .collect::<Vec<_>>();
        (stop, replies)
    });
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(host.scheduler.usage(), Ok(peak));
    let accepted = replies
        .into_iter()
        .map(|reply| reply.result().expect("import"))
        .collect::<Vec<_>>();
    assert_eq!(accepted.len(), limit);
    println!(
        "import {burst} {limit} {} {} {workers} {elapsed}",
        denied.len(),
        peak.bytes
    );
    healthy.finish(stop, &accepted, &denied);
}
