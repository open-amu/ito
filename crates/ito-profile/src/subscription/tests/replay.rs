//! A slow consumer can miss statuses, never a durable change. After
//! pruning the new baseline replaces every old row under the same grant.

use super::*;
use crate::{
    Activity, Desired, PrincipalId, WaitReason,
    coordinator::{Parked, Report},
};
use ito_ports::watch::Retention;

fn prune(app: &ProfileClient, through: u64) {
    let store = &app.shared.store;
    let cleared = store
        .prune(
            store.history(),
            Retention {
                seconds: 0,
                bytes: 0,
            },
        )
        .expect("prune");
    assert_eq!(cleared.retained_after, through);
    assert!(!cleared.more);
}

#[test]
fn pruning_before_or_after_delivery_rebuilds_once_in_the_same_sixteenth_slot() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let others = (0..15)
        .map(|_| app.subscribe(Filter::All).expect("reserve"))
        .collect::<Vec<_>>();
    let stream = app.subscribe(Filter::All).expect("last");
    start_empty(&stream);
    let first = create(&app);
    prune(&app, first.sequence.get());
    let initial = full(&stream);
    assert_eq!(initial, [app.task_view(first.task).expect("one")]);
    let key = crate::fixture::next_window(&app);
    let control_version = app
        .pause(first.task, Some(first.control_version))
        .expect("pause");
    let paused = crate::fixture::receipt(&app, key).expect("pause receipt");
    assert_eq!(paused.control_version, control_version);
    let change = changes(&stream);
    assert_eq!(change.len(), 1);
    assert_eq!(change[0].record.sequence, paused.sequence);
    assert_eq!(applied(&stream).scanned(), first.sequence.get());
    let second = create(&app);
    prune(&app, second.sequence.get());
    let snapshot = app
        .shared
        .store
        .watch_capacity()
        .snapshot()
        .expect("snapshot");
    let held = (0..3)
        .map(|_| {
            app.shared
                .store
                .watch_capacity()
                .snapshot()
                .expect("snapshot")
        })
        .collect::<Vec<_>>();
    assert_eq!(stream.next(Duration::ZERO), Err(BUSY));
    assert_eq!(app.subscribe(Filter::All).err(), Some(BUSY));
    drop(snapshot);
    let rebuilt = full(&stream);
    assert_eq!(
        rebuilt,
        [
            app.task_view(first.task).expect("paused"),
            app.task_view(second.task).expect("second")
        ]
    );
    assert_eq!(rebuilt[0].record.desired, Desired::Paused);
    assert_eq!(applied(&stream).scanned(), second.sequence.get());
    assert_eq!(app.subscribe(Filter::All).err(), Some(BUSY));
    drop(held);
    assert_eq!(stream.next(Duration::ZERO), Ok(None));
    assert_eq!(full(&others[0]), rebuilt);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn hidden_changes_advance_only_the_internal_position() {
    let (_sessions, _temp, host, app) = profile();
    let other = host
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    let stream = app.subscribe(Filter::All).expect("stream");
    let start = start_empty(&stream);
    let hidden = create(&other);
    assert_eq!(stream.next(Duration::ZERO), Ok(None));
    assert_eq!(applied(&stream), start);
    let first = create(&app);
    let changed = changes(&stream);
    assert_eq!(changed, [app.task_view(first.task).expect("visible")]);
    assert_eq!(applied(&stream).scanned(), hidden.sequence.get());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_stable_obstacle_evicted_from_recent_is_still_visible_in_a_full_list() {
    let (_temp, app, first) = crate::fixture::unscheduled();
    for row in std::iter::once(first).chain((0..64).map(|_| create(&app))) {
        let task = app.task(row.task).expect("current");
        app.shared
            .parking
            .set(&task, Report::Waiting(Parked::Capacity));
    }
    let rows = full(&app.subscribe(Filter::All).expect("subscribe"));
    assert_eq!(rows.len(), 65);
    assert_eq!(rows[0], app.task_view(first.task).expect("current status"));
    assert!(
        rows.iter()
            .all(|view| view.status.activity == Activity::Waiting(WaitReason::Capacity))
    );
    app.shared.stop();
    app.shared.announcers.join().expect("join");
    app.shared.store.close().expect("close");
    app.shared.lock.cancel_startup().expect("no writer");
}

#[test]
fn a_future_observation_waits_for_the_matching_revision_and_arrives_only_once() {
    let (_temp, app, first) = crate::fixture::unscheduled();
    let stream = app.subscribe(Filter::Task(first.task)).expect("subscribe");
    assert_eq!(full(&stream)[0].record.sequence, first.sequence);
    let key = crate::fixture::next_window(&app);
    let control_version = app
        .pause(first.task, Some(first.control_version))
        .expect("pause");
    let pause = crate::fixture::receipt(&app, key).expect("pause receipt");
    assert_eq!(pause.control_version, control_version);
    stream
        .with_stream(|queue| {
            let (runtime, stage) = following(queue);
            super::super::polling::advance(runtime, stage, app.scope, |_| Duration::ZERO)?;
            assert!(matches!(stage, Poll::Queued));
            Ok(())
        })
        .expect("pause queued");
    let key = crate::fixture::next_window(&app);
    let control_version = app
        .resume(first.task, Some(pause.control_version))
        .expect("resume");
    let resume = crate::fixture::receipt(&app, key).expect("resume receipt");
    assert_eq!(resume.control_version, control_version);
    let current = app.task(first.task).expect("resumed");
    app.shared
        .parking
        .set(&current, Report::Waiting(Parked::Files));
    let earlier = changes(&stream);
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].record.sequence, pause.sequence);
    assert_eq!(earlier[0].status.activity, Activity::Idle);
    let later = changes(&stream);
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].record.sequence, resume.sequence);
    assert_eq!(later[0], app.task_view(first.task).expect("current"));
    assert_eq!(
        later[0].status.activity,
        Activity::Blocked(crate::TaskBlocker::Files)
    );
    assert_eq!(stream.next(Duration::ZERO), Ok(None));
    assert_eq!(applied(&stream).scanned(), resume.sequence.get());
    app.shared.stop();
    app.shared.announcers.join().expect("join");
    app.shared.store.close().expect("close");
    app.shared.lock.cancel_startup().expect("no writer");
}

#[test]
fn a_full_list_charges_its_inline_task_views_and_releases_each_snapshot_credit() {
    use ito_ports::watch::{SNAPSHOT_BYTES, SNAPSHOTS};
    let (_temp, app, _) = crate::fixture::unscheduled();
    for _ in 1..65 {
        create(&app);
    }
    let mut subscriptions = Vec::new();
    for _ in 0..16 {
        let stream = app.subscribe(Filter::All).expect("reserve");
        let rows = full(&stream);
        assert_eq!(rows.len(), 65);
        assert_eq!(rows[0].title.as_deref(), Some("a"));
        assert!(rows[1..].iter().all(|r| r.title.as_deref() == Some("x")));
        assert!(rows.capacity() * size_of::<TaskView>() <= SNAPSHOT_BYTES);
        subscriptions.push(stream);
    }
    let capacity = app.shared.store.watch_capacity();
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    let temporary = (0..SNAPSHOTS)
        .map(|_| capacity.snapshot().expect("snapshot"))
        .collect::<Vec<_>>();
    assert_eq!(capacity.snapshot().err(), Some(StoreFailure::Busy));
    drop(temporary);
    drop(subscriptions);
    let _slots = (0..16)
        .map(|_| capacity.subscription().expect("returned"))
        .collect::<Vec<_>>();
    assert_eq!(capacity.subscription().err(), Some(StoreFailure::Busy));
    eprintln!(
        "65 rows, 16 lists: projection={} task_view={} status={} full_rows={} change_bytes={}",
        size_of::<crate::Projection>(),
        size_of::<TaskView>(),
        size_of::<crate::TaskStatus>(),
        SNAPSHOT_BYTES * SNAPSHOTS / size_of::<TaskView>(),
        (usize::from(ito_ports::watch::SCAN_ROWS) + ito_ports::watch::STATUS_ROWS)
            * size_of::<TaskView>()
    );
    app.shared.stop();
    app.shared.announcers.join().expect("join");
    app.shared.store.close().expect("close");
    app.shared.lock.cancel_startup().expect("no writer");
}
