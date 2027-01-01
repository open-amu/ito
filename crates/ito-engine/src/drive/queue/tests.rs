//! A queue decision uses the caller's eligible writers and monotonic samples.
//! Replaying old progress must not reward the same bytes twice.

use super::{Cooldown, QueuePosition::*, Stall, YieldOrder::*};
use crate::fixtures::ready;
use core::time::Duration;
use ito_domain::{ExecutionId, Task};

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[test]
fn playback_overrides_cooling_and_alone_can_displace_an_active_download() {
    let writers = [Idle, Stalled, Downloading(0), Downloading(u64::MAX)];
    assert!(writers.is_sorted());
    assert!(Restart < Playback && Playback < Waiting && Waiting < Cooling && Cooling < Probe);
    assert_eq!(
        writers.map(|writer| Restart.can_displace(writer)),
        [true, true, false, false]
    );
    assert_eq!(writers.map(|writer| Probe.can_displace(writer)), [false; 4]);
    for (playback, cooling, rank, allowed) in [
        (true, true, Playback, [true; 4]),
        (true, false, Playback, [true; 4]),
        (false, false, Waiting, [true, true, false, false]),
        (false, true, Cooling, [false; 4]),
    ] {
        assert_eq!(super::QueuePosition::new(playback, cooling), rank);
        assert_eq!(writers.map(|order| rank.can_displace(order)), allowed);
        if rank != Cooling {
            assert_eq!(writers.map(|order| order.allows(playback)), allowed);
        }
    }
}

#[test]
fn consecutive_stalls_double_the_delay_up_to_an_hour_and_expire_at_the_boundary() {
    use Cooldown::*;
    assert_eq!(Cooldown::default(), None);
    assert!(!None.active(Duration::ZERO));
    for (before, after, seconds) in [
        (None, TenMinutes, 600),
        (TenMinutes, TwentyMinutes, 1_200),
        (TwentyMinutes, FortyMinutes, 2_400),
        (FortyMinutes, OneHour, 3_600),
        (OneHour, OneHour, 3_600),
    ] {
        assert_eq!(before.next(), after);
        assert!(after.active(at(seconds) - Duration::from_nanos(1)));
        assert!(!after.active(at(seconds)));
        assert!(!after.active(Duration::MAX));
    }
}

#[test]
fn old_pieces_and_duplicates_never_extend_the_initial_ten_minutes() {
    let task = ready();
    let mut stall = Stall::default();
    assert!(!stall.advanced());
    assert_eq!(stall.observe(&task, 8, 0, at(100)), Downloading(8));
    assert_eq!(stall.observe(&task, 3, 0, at(400)), Downloading(3));
    assert_eq!(stall.observe(&task, 8, 0, at(699)), Downloading(8));
    assert_eq!(stall.observe(&task, 8, 0, at(700)), Stalled);
    assert!(!stall.advanced());
    assert_eq!(stall.observe(&task, 9, 0, at(700)), Downloading(9));
    assert!(stall.advanced());
    assert_eq!(stall.observe(&task, 9, 0, at(1_299)), Downloading(9));
    assert_eq!(stall.observe(&task, 9, 0, at(1_300)), Stalled);
    assert!(stall.advanced());
}

#[test]
fn a_late_baseline_does_not_shorten_the_wait_at_the_clock_limit() {
    let task = ready();
    let mut stall = Stall::default();
    let start = Duration::MAX - at(600);
    let before = Duration::MAX - Duration::from_nanos(1);
    assert_eq!(stall.observe(&task, 0, 0, start), Downloading(0));
    assert_eq!(stall.observe(&task, 0, 0, before), Downloading(0));
    assert_eq!(stall.observe(&task, 0, 0, Duration::MAX), Stalled);
    assert_eq!(stall.observe(&task, 1, 0, Duration::MAX), Downloading(1));
    assert!(stall.advanced());
}

#[test]
fn a_new_execution_or_control_version_discards_the_old_baseline_and_progress() {
    let task = ready();
    let owner = task.execution();
    let paused = task
        .pause(owner.task, task.control_version())
        .expect("pause");
    let resumed = paused
        .resume(owner.task, paused.control_version())
        .expect("resume");
    let replacement = Task::new(
        owner.task,
        ExecutionId::new(10).expect("different execution"),
        owner.session,
        task.download(),
    );
    for next in [replacement, resumed] {
        let mut stall = Stall::default();
        stall.observe(&task, 8, 0, at(0));
        stall.observe(&task, 9, 0, at(1));
        assert!(stall.advanced());
        assert_eq!(stall.observe(&next, 2, 0, at(601)), Downloading(2));
        assert!(!stall.advanced());
        assert_eq!(stall.observe(&next, 3, 0, at(1_201)), Downloading(3));
        assert!(stall.advanced());
    }
}

#[test]
fn a_slow_source_keeps_the_slot_while_payload_arrives_before_the_first_complete_piece() {
    let task = ready();
    let mut stall = Stall::default();
    assert_eq!(stall.observe(&task, 0, 0, at(0)), Downloading(0));
    let mut payload = 0u64;
    for second in [599, 1198, 1797] {
        payload += 16_384;
        assert_eq!(stall.observe(&task, 0, payload, at(second)), Downloading(0));
    }
    assert!(stall.advanced());
    assert_eq!(stall.observe(&task, 0, payload, at(2397)), Stalled);
}

#[test]
fn a_settings_only_suffix_preserves_the_original_first_stalled_second() {
    let task = ready();
    let previous = task.control_version();
    let next = task
        .configure_task(task.execution().task, previous)
        .expect("settings");
    let mut stall = Stall::default();
    assert_eq!(stall.observe(&task, 1, 0, at(7)), Downloading(1));
    stall.carry_settings(&next, previous);
    assert_eq!(stall.observe(&next, 1, 0, at(606)), Downloading(1));
    assert_eq!(stall.observe(&next, 1, 0, at(607)), Stalled);
    assert!(!stall.advanced());

    let after = next
        .configure_task(task.execution().task, next.control_version())
        .expect("again");
    stall.carry_settings(&after, previous);
    assert_eq!(stall.observe(&after, 1, 0, at(608)), Downloading(1));
}
