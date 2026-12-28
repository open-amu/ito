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
    assert_eq!(TaskBlocker::Retry.action(), crate::TaskAction::Wait);
    let pending = ProfileError::Driver(ito_libtorrent::DriverError::Pending);
    assert_eq!(
        TaskBlocker::after_failure(ito_domain::Desired::Run, pending),
        TaskBlocker::Retry
    );
}

#[test]
fn only_idle_sessions_needed_now_get_a_yield_request() {
    let mut slots = Slots::default();
    let [first, second, third] = [1, 2, 3].map(|key| {
        let signal = Arc::new(Signal::new());
        let slot = Slot {
            task_id: TaskId::new(key).expect("task"),
            signal: signal.clone(),
            worker: thread::spawn(|| Ok(SessionExit::Finished)),
        };
        slots.active.insert(key, slot);
        signal
    });
    let marked = || [&first, &second, &third].map(|signal| signal.requested());
    slots.request_capacity(1, |task| task.get() != 1);
    assert_eq!(marked(), [false, true, false]);
    slots.request_capacity(2, |task| task.get() != 2);
    assert_eq!(marked(), [true, false, true]);
    slots.request_capacity(0, |_| true);
    assert_eq!(marked(), [false; 3]);
    assert!(!first.begin_yield());
    slots.request_capacity(1, |task| task.get() == 3);
    assert!(third.begin_yield());
    // Even a later slot in the map already draining must count before
    // the first writer is asked. Playback no longer knows the third.
    slots.request_capacity(1, |task| task.get() != 3);
    assert_eq!(marked(), [false; 3]);
    slots.request_capacity(2, |_| true);
    assert_eq!(marked(), [true, false, false]);
    slots.request_capacity(0, |_| true);
    assert_eq!(marked(), [false; 3]);
    assert!(third.retiring());
    for slot in slots.active.into_values() {
        assert_eq!(slot.worker.join().expect("join"), Ok(SessionExit::Finished));
    }
}

#[test]
fn a_long_retirement_keeps_the_sample_that_allowed_it_to_yield() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task = shared.task(row.task).expect("task");
    let completion = Some(ito_domain::Completion::WantedOnly);
    shared.reports.set(&task, None, completion);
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
    assert_eq!(shared.reports.get(&task), (None, completion));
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
    assert_eq!(client.blocker(task_id), Ok(Some(TaskBlocker::Worker)));
    client
        .remove(client.request().expect("key"), task_id, row.control_version)
        .expect("remove");
    let reason = client.blocker(task_id);
    assert!(slots.active(task_id));
    assert_eq!(slots.join(shared), Err(ProfileError::Thread));
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
    assert_eq!(reason, Ok(Some(TaskBlocker::Worker)));
}
