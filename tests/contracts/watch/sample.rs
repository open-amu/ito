//! Transient progress is disposable and can never consume a durable batch slot.

use super::*;
use ito_runtime::watch::Sample;

#[test]
fn samples_coalesce_by_visible_task_without_mutating_revisions_or_acknowledgments() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let other = host.client(2);
    let task = create(&host, client, 1).task;
    let second = create(&host, client, 2).task;
    let private = create(&host, other, 3).task;
    let watch = Watch::new(host.store.as_ref());
    let before = view(&watch, client);
    let totals = db.totals();
    let mut stream = watch
        .subscribe(scope, before.cursor(), ONE)
        .expect("subscribe");
    let sample = |task, rate| Sample {
        task,
        bytes_per_second: rate,
        peers: 2,
    };
    for update in [
        sample(task, 1),
        sample(second, 3),
        sample(task, 2),
        sample(private, 4),
    ] {
        stream.offer(scope, update).expect("coalesce");
    }
    assert_eq!(
        stream.samples(scope, NOW).expect("first"),
        vec![sample(second, 3), sample(task, 2)]
    );
    for rate in 0..10 {
        stream.offer(scope, sample(task, rate)).expect("latest");
    }
    assert!(
        stream
            .samples(scope, Duration::from_millis(249))
            .expect("early")
            .is_empty()
    );
    assert_eq!(
        stream
            .samples(scope, Duration::from_millis(250))
            .expect("next"),
        vec![sample(task, 9)]
    );
    assert_eq!(before, view(&watch, client));
    assert_eq!(db.totals(), totals);
    assert!(
        stream
            .next_batch(scope, NOW)
            .expect("no durable event")
            .is_none()
    );
    assert_eq!(stream.last_applied(), before.cursor());

    let single = watch
        .snapshot(scope, Filter::Task(task))
        .expect("task filter")
        .into_view(scope)
        .expect("one task");
    let mut filtered = watch
        .subscribe(scope, single.cursor(), ONE)
        .expect("filtered");
    filtered.offer(scope, sample(second, 7)).expect("invisible");
    assert!(filtered.samples(scope, NOW).expect("none").is_empty());
}

#[test]
fn the_sixty_fifth_sample_evicts_only_the_oldest_progress_without_dropping_events() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let mut stream = watch
        .subscribe(scope, view(&watch, client).cursor(), ALL)
        .expect("subscribe");
    let mut tasks = Vec::new();
    for request in 1..=65 {
        let task = create(&host, client, request).task;
        stream
            .offer(
                scope,
                Sample {
                    task,
                    bytes_per_second: request,
                    peers: 1,
                },
            )
            .expect("sample");
        tasks.push(task);
    }
    let progress = stream.samples(scope, NOW).expect("bounded");
    assert_eq!(progress.len(), 64);
    assert_eq!(progress[0].task, tasks[1]);
    let events = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("all revisions");
    assert_eq!(events.changes().len(), 65);
    assert_eq!(events.changes()[0].task, tasks[0]);
    assert_eq!(db.totals().events, 65);
}
