//! New progress can change the price of a handoff. The request that
//! still qualifies must survive until the next fresh sample.

use super::*;
use ito_engine::drive::queue::{QueuePosition, YieldOrder::*};

fn playback() -> SlotPressure {
    SlotPressure::test_request(
        TaskId::new(9).expect("ninth"),
        ControlVersion::INITIAL,
        QueuePosition::Playback,
    )
}

#[test]
fn continuous_progress_keeps_playback_pressure_but_withdraws_a_stall_request() {
    let (_, task, _) = crate::fixture::confirmed(7);
    let signal = Signal::new();
    let ordinary = waiters(1).next().expect("download");
    signal.publish(&task, Some(Stalled));
    let previous = signal.offer().expect("stalled");
    assert!(signal.request(previous, ordinary));
    signal.publish(&task, Some(Downloading(1)));
    assert!(!signal.begin_yield(ordinary, true));
    assert!(!signal.request(previous, ordinary));
    assert!(signal.request(signal.offer().expect("moving"), playback()));
    signal.publish(&task, Some(Downloading(2)));
    assert!(
        signal.begin_yield(playback(), true),
        "new piece erased an urgent request"
    );
    assert_eq!(
        signal.claimed(),
        Some((task.control_version(), Downloading(2), true))
    );
    assert!(!signal.begin_yield(playback(), true));
    signal.withdraw();
    signal.clear();
    assert!(signal.retiring());
}

#[test]
fn an_intervening_reader_or_intent_change_cancels_even_urgent_pressure() {
    let (_, task, _) = crate::fixture::confirmed(8);
    let signal = Signal::new();
    signal.publish(&task, Some(Downloading(1)));
    assert!(signal.request(signal.offer().expect("moving"), playback()));
    signal.publish(&task, None);
    assert!(!signal.begin_yield(playback(), false));
    signal.publish(&task, Some(Downloading(1)));
    assert!(signal.request(signal.offer().expect("moving"), playback()));
    let paused = task
        .pause(task.execution().task, task.control_version())
        .expect("pause");
    signal.publish(&paused, Some(Idle));
    assert!(!signal.begin_yield(playback(), false));
}

#[test]
fn a_second_playback_claim_does_not_replace_the_first_waiter_during_a_rescan() {
    let mut slots = Slots::default();
    let [first, second] = [1, 2].map(|key| {
        let signal = Arc::new(Signal::new());
        signal.publish_initial(ito_domain::ExecutionId::new(key).expect("execution"));
        slots.active.insert(
            key,
            Slot {
                task_id: TaskId::new(key).expect("task"),
                signal: signal.clone(),
                worker: thread::spawn(|| Ok(SessionExit::Finished)),
            },
        );
        signal
    });
    let next = SlotPressure::test_request(
        TaskId::new(10).expect("tenth"),
        ControlVersion::INITIAL,
        QueuePosition::Playback,
    );
    let scan = || slots.request_capacity([playback(), next], |_, _| true);
    scan();
    assert!(second.begin_yield(next, false));
    scan();
    let rescheduled = first.waiting();
    slots.request_capacity([next], |_, _| true);
    assert!(!first.begin_yield(playback(), false));
    assert!(!first.begin_yield(next, false));
    for slot in slots.active.into_values() {
        assert_eq!(
            slot.worker.join().expect("joined"),
            Ok(SessionExit::Finished)
        );
    }
    assert_eq!(
        rescheduled,
        Some(playback()),
        "second request reserved two slots"
    );
}

#[test]
fn a_restart_that_cannot_displace_any_writer_leaves_the_offer_for_playback() {
    let (_, task, _) = crate::fixture::confirmed(7);
    let mut slots = Slots::default();
    for key in 1..=8 {
        let signal = Arc::new(Signal::new());
        signal.publish(&task, Some(Downloading(key)));
        slots.active.insert(
            key,
            Slot {
                task_id: TaskId::new(key).expect("download"),
                signal,
                worker: thread::spawn(|| Ok(SessionExit::Finished)),
            },
        );
    }
    let restart = SlotPressure::test_request(
        TaskId::new(10).expect("interrupted"),
        ControlVersion::INITIAL,
        QueuePosition::Restart,
    );
    slots.request_capacity([restart, playback()], |_, _| true);
    let requests = slots
        .active
        .values()
        .filter_map(|slot| Some((slot.task_id.get(), slot.signal.waiting()?)))
        .collect::<Vec<_>>();
    for slot in slots.active.into_values() {
        assert_eq!(
            slot.worker.join().expect("joined"),
            Ok(SessionExit::Finished)
        );
    }
    assert_eq!(
        requests,
        [(1, playback())],
        "restart consumed a playback-only offer"
    );
}
