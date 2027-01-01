//! Ranking is provisional until admission claims the live request.

mod edits;
mod managed;

use super::*;
use crate::{
    coordinator::{Coordinator, finish},
    fixture,
};

#[test]
fn expiration_between_ranking_and_assignment_cannot_borrow_playback_priority() {
    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let task = app.task(fixture::add(&app, 2).task).expect("unstarted");
    let start = Instant::now();
    shared.demand.set_time(start);
    assert!(shared.demand.request_reader(&task, start));
    let mut owner = Coordinator::default();
    let mut scan = Scan::default();
    let id = task.execution().task;
    owner
        .visit(
            shared,
            shared.delivery_snapshot(id),
            super::super::Admission::Rank(&mut scan),
        )
        .expect("rank");
    shared.demand.set_time(start + Duration::from_secs(30));
    assert!(!shared.demand.reader_pending(&task, shared.demand.now()));
    owner.allocate(shared, scan).expect("admission");
    let admitted = owner.slots.active(id);
    shared.stop();
    owner.slots.join(shared).expect("join");
    shared.announcers.join().expect("stop");
    finish::certify(shared, &mut owner.slots).expect("clean");
    assert!(!admitted, "an expired request borrowed its former rank");
}

#[test]
fn playback_after_a_full_page_still_leads_and_free_slots_do_not_create_pressure() {
    let mut scan = Scan::default();
    let start = Instant::now();
    let at = |number, position| {
        SlotPressure::test_request(
            TaskId::new(number).expect("queued"),
            ControlVersion::INITIAL,
            position,
        )
    };
    for number in 1..=65 {
        scan.insert(start, at(number, QueuePosition::Waiting));
    }
    scan.insert(start, at(66, QueuePosition::Playback));
    scan.insert(start, at(67, QueuePosition::Restart));
    scan.insert(start, at(68, QueuePosition::Probe));
    assert_eq!(
        scan.waiting()
            .map(|entry| entry.task.get())
            .collect::<Vec<_>>(),
        [67, 66, 1, 2, 3, 4, 5, 6]
    );
    for position in [QueuePosition::Cooling, QueuePosition::Probe] {
        let mut scan = Scan::default();
        scan.insert(start, at(1, position));
        let candidate = scan.waiting().next().expect("may fill a free slot");
        assert!(!candidate.allows(YieldOrder::Idle));
    }
}

#[test]
fn a_free_slot_preserves_the_stall_backoff_until_new_data_or_new_intent() {
    use QueuePosition::*;
    let (_, task, _) = fixture::confirmed(7);
    let intent = task.control_version();
    let id = task.execution().task;
    let mut queue = SessionQueue::default();
    let rank = |queue: &mut SessionQueue, task: &Task, playback, seconds| {
        let mut scan = Scan::default();
        queue.offer(
            &mut scan,
            task,
            None,
            playback,
            None,
            Duration::from_secs(seconds),
        );
        scan.waiting().next().expect("place").position
    };
    assert_eq!(rank(&mut queue, &task, false, 0), Waiting);
    queue.admitted(id);
    assert!(queue.0.is_empty());
    for (now, advanced, seconds) in [
        (600, false, 600),
        (1800, false, 1200),
        (3600, false, 2400),
        (6600, true, 600),
    ] {
        queue.yielded(
            &task,
            intent,
            YieldOrder::Stalled,
            advanced,
            Duration::from_secs(now),
        );
        assert_eq!(rank(&mut queue, &task, false, now + seconds - 1), Cooling);
        assert_eq!(rank(&mut queue, &task, true, now + seconds - 1), Playback);
        assert_eq!(rank(&mut queue, &task, false, now + seconds), Waiting);
        queue.admitted(id);
    }
    let paused = task.pause(id, intent).expect("pause");
    let resumed = paused
        .resume(id, paused.control_version())
        .expect("new intent");
    assert_eq!(rank(&mut queue, &resumed, false, 7201), Waiting);
    queue.yielded(
        &resumed,
        intent,
        YieldOrder::Stalled,
        false,
        Duration::from_secs(7300),
    );
    assert_eq!(rank(&mut queue, &resumed, false, 7301), Waiting);
    queue.forget(id);
    assert!(queue.0.is_empty());
}

#[test]
fn eight_failed_probes_cannot_hide_the_next_waiter_when_all_retries_are_due() {
    use super::super::{Parked, Slots};
    let (_temp, app, row) = fixture::unscheduled();
    let initial = app.task(row.task).expect("template");
    let mut slots = Slots::default();
    let mut tasks = Vec::new();
    for number in 1..=9 {
        tasks.push(Task::new(
            TaskId::new(number).expect("task"),
            ito_domain::ExecutionId::new(number).expect("execution"),
            initial.execution().session,
            initial.download(),
        ));
    }
    let rank = |slots: &mut Slots| {
        let mut scan = Scan::default();
        for task in &tasks {
            slots
                .queue
                .offer(&mut scan, task, None, false, None, Duration::ZERO);
        }
        scan.waiting()
            .map(|entry| entry.task.get())
            .collect::<Vec<_>>()
    };
    assert_eq!(rank(&mut slots), [1, 2, 3, 4, 5, 6, 7, 8]);
    for task in &tasks[..8] {
        slots.defer(&app.shared, task, Parked::Files);
    }
    for task in &tasks[..8] {
        assert!(!slots.retrying(
            task.execution().task,
            task.control_version(),
            Instant::now() + Duration::from_secs(1)
        ));
    }
    let next = rank(&mut slots);
    app.shared.stop();
    app.shared.announcers.join().expect("stopped");
    app.shared.store.close().expect("closed");
    app.shared.lock.cancel_startup().expect("unused");
    assert_eq!(next[0], 9, "all slots empty but the ninth still cannot run");
}

#[test]
fn only_the_same_playback_wait_still_has_priority_after_a_writer_joins() {
    use QueuePosition::*;
    let place = |id, position, intent| {
        SlotPressure::test_request(
            TaskId::new(id).expect("task"),
            ControlVersion::new(intent).expect("intent"),
            position,
        )
    };
    let now = Instant::now();
    let reader = place(9, Playback, 1);
    for (next, winner) in [
        (reader, 9),
        (place(9, Waiting, 1), 1),
        (place(9, Playback, 2), 1),
    ] {
        let mut scan = Scan::default();
        scan.returned(reader);
        for id in 1..=8 {
            scan.insert(now, place(id, Restart, 1));
        }
        scan.insert(now, next);
        assert_eq!(scan.waiting().next().expect("first").task.get(), winner);
    }
}
