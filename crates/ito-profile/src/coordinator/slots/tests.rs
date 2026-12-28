//! A retry deadline applies only to one intent. Yield requests describe
//! the current shortage and must be withdrawn as soon as it disappears.

#[cfg(unix)]
mod close;
mod drain;
mod reading;
mod registration;

use super::*;
use ito_domain::ControlVersion;

#[test]
fn a_deferred_task_does_not_consume_capacity_and_a_new_intent_skips_the_delay() {
    let mut slots = Slots::default();
    let task_id = TaskId::new(1).expect("task");
    let first = ControlVersion::INITIAL;
    let second = ControlVersion::new(first.get() + 1).expect("intent");
    let now = Instant::now();
    slots.retry.insert(task_id.get(), (first, now));
    assert!(slots.retrying(task_id, first, now));
    assert!(!slots.full());
    assert!(!slots.retrying(task_id, second, now));
    assert!(slots.retry.is_empty());
    slots.retry.insert(task_id.get(), (second, now));
    assert!(!slots.retrying(task_id, second, now + Duration::from_secs(1)));
    assert!(slots.retry.is_empty());
}

#[test]
fn only_idle_sessions_needed_now_get_a_yield_request() {
    let mut slots = Slots::default();
    let [first, second, third] = [1, 2, 3].map(|key| {
        let signal = Arc::new(Signal::new());
        signal.publish_initial(ito_domain::ExecutionId::new(key).expect("execution"));
        let slot = Slot {
            task_id: TaskId::new(key).expect("task"),
            signal: signal.clone(),
            worker: thread::spawn(|| Ok(SessionExit::Finished)),
        };
        slots.active.insert(key, slot);
        signal
    });
    let marked = || [&first, &second, &third].map(|signal| signal.requested());
    slots.request_capacity(1, |task, _| task.get() != 1);
    assert_eq!(marked(), [false, true, false]);
    slots.request_capacity(2, |task, _| task.get() != 2);
    assert_eq!(marked(), [true, false, true]);
    slots.request_capacity(0, |_, _| true);
    assert_eq!(marked(), [false; 3]);
    assert!(!first.begin_yield());
    slots.request_capacity(1, |task, _| task.get() == 3);
    assert!(third.begin_yield());
    // Even a later slot in the map already draining must count before
    // the first writer is asked. Playback no longer knows the third.
    slots.request_capacity(1, |task, _| task.get() != 3);
    assert_eq!(marked(), [false; 3]);
    slots.request_capacity(2, |_, _| true);
    assert_eq!(marked(), [true, false, false]);
    slots.request_capacity(0, |_, _| true);
    assert_eq!(marked(), [false; 3]);
    assert!(third.retiring());
    for slot in slots.active.into_values() {
        assert_eq!(slot.worker.join().expect("join"), Ok(SessionExit::Finished));
    }
}

#[test]
fn a_long_retirement_keeps_the_report_that_allowed_it_to_yield() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task = shared.task(row.task).expect("task");
    shared.parking.set(&task, Report::Idle);
    let mut slots = Slots::default();
    let signal = Arc::new(Signal::new());
    *signal.heartbeat.lock().expect("age") = Instant::now() - Duration::from_secs(61);
    assert!(signal.request());
    assert!(signal.begin_yield());
    let (release, hold) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        hold.recv().expect("drain");
        Ok(SessionExit::Finished)
    });
    slots.active.insert(
        row.task.get(),
        Slot {
            task_id: row.task,
            signal,
            worker,
        },
    );
    slots.reap(shared).expect("heartbeat");
    assert_eq!(shared.parking.get(&task), Report::Idle);
    release.send(()).expect("return");
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("join");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn a_panicked_session_remains_blocked_when_the_user_changes_intent() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task_id = row.task;
    let mut slots = Slots::default();
    let slot = Slot {
        task_id,
        signal: Arc::new(Signal::new()),
        worker: thread::spawn(|| panic!("lost session")),
    };
    slots.finish(slot, shared, None).expect("quarantine");
    assert_eq!(
        client.task_view(task_id).map(crate::status::obstacle),
        Ok(Some(crate::status::Worker))
    );
    client
        .remove(client.request().expect("key"), task_id, row.control_version)
        .expect("remove");
    let reason = client.task_view(task_id).map(crate::status::obstacle);
    assert!(slots.active(task_id));
    assert_eq!(slots.join(shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
    assert_eq!(reason, Ok(Some(crate::status::Worker)));
}

#[test]
fn a_subscriber_sees_a_panicked_session_without_a_new_event() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task_id = row.task;
    let cursor = client
        .snapshot(crate::Filter::Task(task_id))
        .expect("view")
        .cursor();
    let mut stream = client
        .subscribe(cursor, std::num::NonZeroU16::MIN)
        .expect("subscribe");
    let mut slots = Slots::default();
    let latest = client.task(task_id).expect("task");
    let slot = Slot {
        task_id,
        signal: Arc::new(Signal::new()),
        worker: thread::spawn(|| panic!("lost session")),
    };
    slots
        .finish(slot, shared, Some(latest))
        .expect("quarantine");
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("worker update");
    assert!(batch.durable.is_none());
    let [update] = batch.statuses.as_slice() else {
        panic!("one final status");
    };
    assert_eq!(update.task, task_id);
    assert_eq!(update.control_version, row.control_version);
    assert_eq!(
        update.status.activity,
        crate::Activity::Blocked(crate::status::Worker)
    );
    assert_eq!(stream.last_applied(), cursor);
    stream.close();
    assert_eq!(slots.join(shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}

#[test]
fn a_pause_between_the_last_read_and_join_gets_one_worker_update_for_its_intent() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task_id = row.task;
    let mut view = client.snapshot(crate::Filter::Task(task_id)).expect("view");
    let mut stream = client
        .subscribe(view.cursor(), std::num::NonZeroU16::MIN)
        .expect("subscribe");
    let mut slots = Slots::default();
    let latest = client.task(task_id).expect("last read before join");
    let paused = client
        .pause(client.request().expect("key"), task_id, row.control_version)
        .expect("pause");
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("pause");
    view.apply(batch.durable.expect("pause event"))
        .expect("apply");
    assert_eq!(view.rows()[0].revision, paused.revision);
    stream.acknowledge(view.cursor()).expect("ack");
    assert_eq!(
        client.task_view(task_id).map(crate::status::obstacle),
        Ok(None)
    );

    let slot = Slot {
        task_id,
        signal: Arc::new(Signal::new()),
        worker: thread::spawn(|| panic!("lost session")),
    };
    slots
        .finish(slot, shared, Some(latest))
        .expect("quarantine");
    slots.reap(shared).expect("next scan");
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("worker update for the pause");
    assert!(batch.durable.is_none());
    let [update] = batch.statuses.as_slice() else {
        panic!("one worker update");
    };
    assert_eq!(update.task, task_id);
    assert_eq!(update.control_version, paused.control_version);
    assert_eq!(
        update.status.activity,
        crate::Activity::Blocked(crate::status::Worker)
    );
    assert_eq!(stream.last_applied(), view.cursor());
    let mut after = 0;
    assert_eq!(shared.parking.recent().since(&mut after).len(), 1);
    slots.reap(shared).expect("unchanged scan");
    assert!(shared.parking.recent().since(&mut after).is_empty());
    assert!(slots.active(task_id));
    stream.close();
    assert_eq!(slots.join(shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}
