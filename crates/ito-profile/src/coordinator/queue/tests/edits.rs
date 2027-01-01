//! Every ordinary candidate uses the same order as coalescing, including
//! when no move was necessary. Failed probes still defer to runnable work.

use super::*;

#[test]
fn moving_an_already_first_task_must_work_even_after_a_late_scan() {
    let now = Instant::now();
    for deferred in [false, true] {
        let mut scan = Scan::default();
        for task in [2, 1] {
            let mut waiter = SlotPressure::test_request(
                TaskId::new(task).expect("task"),
                ControlVersion::INITIAL,
                QueuePosition::Waiting,
            );
            waiter.rank = Some(QueueRank {
                place: std::num::NonZeroU64::new(task).expect("position"),
                latest: None,
            });
            waiter.deferred = task == 1 && deferred;
            scan.insert(now + Duration::from_secs(2 - task), waiter);
        }
        assert_eq!(
            scan.waiting().next().expect("first").task.get(),
            if deferred { 2 } else { 1 }
        );
    }
}

#[test]
fn an_explicit_rank_after_the_first_page_wins_only_among_ordinary_waiters() {
    let mut scan = Scan::default();
    let now = Instant::now();
    for task in 1..=70 {
        let mut entry = SlotPressure::test_request(
            TaskId::new(task).expect("task"),
            ControlVersion::INITIAL,
            QueuePosition::Waiting,
        );
        entry.rank = Some(ito_ports::delivery::QueueRank {
            place: std::num::NonZeroU64::new(71 - task).expect("place"),
            latest: ito_ports::acceptance::OperationId::new(42),
        });
        scan.insert(now, entry);
    }
    for (id, position) in [
        (71, QueuePosition::Playback),
        (72, QueuePosition::Restart),
        (73, QueuePosition::Probe),
    ] {
        scan.insert(
            now,
            SlotPressure::test_request(
                TaskId::new(id).expect("task"),
                ControlVersion::INITIAL,
                position,
            ),
        );
    }
    assert_eq!(
        scan.waiting()
            .map(|entry| entry.task.get())
            .collect::<Vec<_>>(),
        [72, 71, 70, 69, 68, 67, 66, 65]
    );
}

#[test]
fn a_move_between_pages_invalidates_ordinary_observations_but_not_playback() {
    let mut scan = Scan::default();
    let now = Instant::now();
    for id in 1..=3 {
        let mut entry = SlotPressure::test_request(
            TaskId::new(id).expect("task"),
            ControlVersion::INITIAL,
            QueuePosition::Waiting,
        );
        entry.rank = Some(ito_ports::delivery::QueueRank {
            place: std::num::NonZeroU64::new(id).expect("place"),
            latest: ito_ports::acceptance::OperationId::new(id / 3),
        });
        scan.insert(now, entry);
    }
    scan.insert(
        now,
        SlotPressure::test_request(
            TaskId::new(4).expect("reader"),
            ControlVersion::INITIAL,
            QueuePosition::Playback,
        ),
    );
    assert_eq!(
        scan.waiting()
            .map(|entry| entry.task.get())
            .collect::<Vec<_>>(),
        [4]
    );
}

#[test]
fn an_edit_cannot_bypass_stall_backoff_before_or_after_a_writer_joins() {
    use crate::{SharingGoal, SharingPolicy, coordinator::Admission};
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    for edited_before_join in [false, true] {
        let mut owner = Coordinator::default();
        let initial = fixture::add(&app, 2);
        let id = initial.task;
        let task = app.task(id).expect("original");
        let edit = || {
            app.configure_task(
                id,
                crate::TaskEdit::Sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
                Some(initial.control_version),
            )
            .expect("edit")
        };
        let joined = if edited_before_join {
            edit();
            app.task(id).expect("new setting")
        } else {
            task
        };
        let now = shared.queue_time();
        owner.slots.queue.yielded(
            &joined,
            initial.control_version,
            YieldOrder::Stalled,
            false,
            now,
        );
        if !edited_before_join {
            edit();
        }
        let mut observe = || {
            let mut scan = Scan::default();
            owner
                .visit(
                    shared,
                    shared.delivery_snapshot(id),
                    Admission::Rank(&mut scan),
                )
                .expect("rank");
            scan.waiting().next().expect("place").position
        };
        assert_eq!(observe(), QueuePosition::Cooling);
        app.pause(id, None).expect("pause");
        app.resume(id, None).expect("resume");
        assert_eq!(observe(), QueuePosition::Waiting);
    }
    shared.stop();
    shared.announcers.join().expect("join");
}
