//! A retry deadline applies only to one intent. Yield requests describe
//! the current shortage and must be withdrawn as soon as it disappears.

#[cfg(unix)]
mod close;
mod drain;
mod pressure;
mod reader;
mod reading;
mod registration;

use super::super::SlotPressure;
use super::*;
use crate::{Filter, ListUpdate, ProfileClient, Subscription, TaskView};

fn waiters(count: u64) -> impl Iterator<Item = SlotPressure> {
    (0..count).map(|key| {
        SlotPressure::test_request(
            TaskId::new(key + 9).expect("task"),
            ControlVersion::INITIAL,
            ito_engine::drive::queue::QueuePosition::Waiting,
        )
    })
}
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
    slots.request_capacity(waiters(1), |task, _| task.get() != 1);
    assert_eq!(marked(), [false, true, false]);
    slots.request_capacity(waiters(2), |task, _| task.get() != 2);
    assert_eq!(marked(), [true, false, true]);
    slots.request_capacity(waiters(0), |_, _| true);
    assert_eq!(marked(), [false; 3]);
    assert!(!first.begin_yield(waiters(1).next().expect("earlier request"), false));
    slots.request_capacity(waiters(1), |task, _| task.get() == 3);
    assert!(third.begin_yield(third.waiting().expect("offer"), false));
    // Even a later slot in the map already draining must count before
    // the first writer is asked. Playback no longer knows the third.
    slots.request_capacity(waiters(1), |task, _| task.get() != 3);
    assert_eq!(marked(), [false; 3]);
    slots.request_capacity(waiters(2), |_, _| true);
    assert_eq!(marked(), [true, false, false]);
    slots.request_capacity(waiters(0), |_, _| true);
    assert_eq!(marked(), [false; 3]);
    assert!(third.retiring());
    for slot in slots.active.into_values() {
        assert_eq!(slot.worker.join().expect("join"), Ok(SessionExit::Finished));
    }
}

fn slow_retirement(check: impl FnOnce(&Shared, &Task, &mut Slots, &Signal)) {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task = shared.task(row.task).expect("task");
    let mut slots = Slots::default();
    let signal = Arc::new(Signal::new());
    *signal.heartbeat.lock().expect("age") = Instant::now() - Duration::from_secs(61);
    let (release, hold) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        hold.recv().expect("drain");
        Ok(SessionExit::Finished)
    });
    slots.active.insert(
        row.task.get(),
        Slot {
            task_id: row.task,
            signal: signal.clone(),
            worker,
        },
    );
    check(shared, &task, &mut slots, &signal);
    release.send(()).expect("return");
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("join");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn a_long_retirement_keeps_the_report_that_allowed_it_to_yield() {
    slow_retirement(|shared, task, slots, signal| {
        shared.parking.set(task, Report::Idle);
        signal.publish_initial(task.execution().id);
        let waiter = waiters(1).next().expect("waiting");
        assert!(signal.request(signal.offer().expect("offer"), waiter));
        assert!(signal.begin_yield(waiter, false));
        slots.reap(shared).expect("heartbeat");
        assert_eq!(shared.parking.get(task), Report::Idle);
    });
}

#[test]
fn a_late_heartbeat_cannot_shorten_the_delay_after_a_damaged_retirement() {
    // The successor is durable, but the old session has not finished
    // closing its driver. Damage does not claim a capacity request.
    slow_retirement(|shared, task, slots, _| {
        for seconds in [1, 2] {
            let delay = Duration::from_secs(seconds);
            // Position the observation before and then after the deadline
            // without relying on the duration of a database read.
            let since = Instant::now() + Duration::from_secs(60);
            shared.parking.damaged(task, since);
            slots.reap(shared).expect("late heartbeat");
            assert_eq!(
                shared.parking.get(task),
                Report::Waiting(Parked::Recheck { since, delay })
            );
            shared.parking.set(
                task,
                Report::Waiting(Parked::Recheck {
                    since: Instant::now() - delay,
                    delay,
                }),
            );
            slots.reap(shared).expect("still stuck");
            assert_eq!(
                shared.parking.get(task),
                Report::Waiting(Parked::Unavailable)
            );
        }
    });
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
        .remove(task_id, Some(row.control_version))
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

fn subscribe(client: &ProfileClient, task: TaskId) -> (Subscription, TaskView) {
    let stream = client.subscribe(Filter::Task(task)).expect("subscribe");
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("list") else {
        panic!("missing baseline");
    };
    let [view]: [TaskView; 1] = rows.try_into().expect("one task");
    assert_eq!(view, client.task_view(task).expect("initial view"));
    (stream, view)
}

fn changed(stream: &Subscription) -> TaskView {
    let Some(ListUpdate::Changed(rows)) = stream.next(Duration::ZERO).expect("change") else {
        panic!("missing update");
    };
    let [update]: [TaskView; 1] = rows.try_into().expect("one updated task");
    update
}

#[test]
fn a_subscriber_sees_a_panicked_session_without_a_new_event() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task_id = row.task;
    let (stream, initial) = subscribe(&client, task_id);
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
    let update = changed(&stream);
    assert_eq!(update.record, initial.record);
    assert_eq!(update.record.task, task_id);
    assert_eq!(update.record.control_version, row.control_version);
    assert_eq!(
        update.status.activity,
        crate::Activity::Blocked(crate::status::Worker)
    );
    assert_eq!(update, client.task_view(task_id).expect("quarantined"));
    assert!(stream.next(Duration::ZERO).expect("no duplicate").is_none());
    stream.cancel();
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
    let (stream, initial) = subscribe(&client, task_id);
    let mut slots = Slots::default();
    let latest = client.task(task_id).expect("last read before join");
    let key = crate::fixture::next_window(&client);
    let control_version = client
        .pause(task_id, Some(row.control_version))
        .expect("pause");
    let paused = crate::fixture::receipt(&client, key).expect("pause receipt");
    assert_eq!(paused.control_version, control_version);
    let view = changed(&stream);
    assert_eq!(view.record.revision, paused.revision);
    assert_eq!(
        view.record.sequence.get(),
        initial.record.sequence.get() + 1
    );
    assert_eq!(view, client.task_view(task_id).expect("pause"));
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
    let update = changed(&stream);
    assert_eq!(update.record, view.record);
    assert_eq!(update.record.task, task_id);
    assert_eq!(update.record.control_version, paused.control_version);
    assert_eq!(
        update.status.activity,
        crate::Activity::Blocked(crate::status::Worker)
    );
    assert_eq!(update, client.task_view(task_id).expect("quarantined"));
    let mut after = 0;
    assert_eq!(shared.parking.recent().since(&mut after).len(), 1);
    slots.reap(shared).expect("unchanged scan");
    assert!(shared.parking.recent().since(&mut after).is_empty());
    assert!(stream.next(Duration::ZERO).expect("no duplicate").is_none());
    assert!(slots.active(task_id));
    stream.cancel();
    assert_eq!(slots.join(shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}
