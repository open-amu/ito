//! Time advances only between calls. A commit can wake the session at the same instant.

use super::DriveAction::*;
use super::DriveOutcome::*;
use super::DriveStep::*;
use super::*;
use ito_ports::clock::MonotonicClock;

const INITIAL: ControlVersion = ControlVersion::INITIAL;
const ZERO: Duration = Duration::ZERO;

#[derive(Default)]
struct Session {
    schedule: DriveSchedule,
    now: Duration,
}

impl MonotonicClock for Session {
    fn elapsed(&self) -> Duration {
        self.now
    }
}

impl Session {
    fn step(&self, ready: &[DriveAction]) -> DriveStep {
        plan_drive(&self.schedule, INITIAL, self.elapsed(), false, ready)
    }

    fn finish(&mut self, action: DriveAction, outcome: DriveOutcome) {
        self.schedule
            .record(INITIAL, action, outcome, self.elapsed());
    }

    fn wake_at(&mut self, millis: u64) {
        self.now = Duration::from_millis(millis);
        self.schedule.wake();
    }
}

#[test]
fn session_runs_one_call_in_priority_order_regardless_of_discovery_order() {
    let mut session = Session::default();
    let actions = [
        Network, Observe, Select, Dispatch, Recover, Control, Restrict,
    ];
    for end in (1..=actions.len()).rev() {
        let next = actions[end - 1];
        assert_eq!(session.step(&actions[..end]), Run(next));
        session.finish(next, Done);
    }
    assert_eq!(session.step(&[Observe]), Wait(Duration::from_secs(1)));
    session.wake_at(1);
    assert_eq!(session.step(&[Observe]), Run(Observe));
}

#[test]
fn restriction_and_control_preempt_every_phase_and_take_turns_even_during_paging() {
    let mut session = Session::default();
    for prior in [None, Some(Select), Some(Observe), Some(Checkpoint)] {
        if let Some(action) = prior {
            session.finish(action, Done);
        }
        let ready = [Recheck, Observe, Select, Control, Restrict];
        assert_eq!(session.step(&ready), Run(Restrict));
        session.finish(Restrict, More);
        assert_eq!(session.step(&ready), Run(Control));
        session.finish(Control, Progress::Paging.into());
    }
}

#[test]
fn continuous_recheck_and_tied_deadlines_rotate_after_one_observation_per_round() {
    let mut session = Session::default();
    let ready = [Network, Sharing, Checkpoint, Recheck, Observe];
    for action in [Recheck, Checkpoint, Sharing, Network]
        .into_iter()
        .cycle()
        .take(12)
    {
        assert_eq!(session.step(&ready), Run(Observe));
        session.finish(Observe, Done);
        assert_eq!(session.step(&ready), Run(action));
        session.finish(action, More);
        assert_eq!(session.step(&ready), Wait(ZERO));
        session.wake_at(0);
    }
}

#[test]
fn the_longest_overdue_action_wins_after_sleep_even_when_it_just_ran() {
    let mut session = Session::default();
    session.finish(Recheck, After(Duration::from_secs(2)));
    session.wake_at(100);
    session.finish(Network, After(Duration::from_secs(1)));
    session.wake_at(3_000);
    assert_eq!(session.step(&[Recheck, Network]), Run(Network));
    session.finish(Network, Done);
    assert_eq!(session.step(&[Recheck]), Wait(ZERO));
    session.wake_at(3_000);
    assert_eq!(session.step(&[Recheck]), Run(Recheck));
}

#[test]
fn busy_work_does_not_delay_other_actions_or_reset_on_another_success() {
    let mut session = Session::default();
    session.finish(Checkpoint, Retry);
    session.wake_at(1);
    assert_eq!(session.step(&[Checkpoint, Sharing]), Run(Sharing));
    session.finish(Sharing, Done);
    session.wake_at(10);
    assert_eq!(session.step(&[Checkpoint]), Run(Checkpoint));
    session.finish(Checkpoint, Retry);
    session.wake_at(11);
    assert_eq!(session.step(&[Checkpoint]), Wait(Duration::from_millis(19)));
    session.wake_at(30);
    session.finish(Checkpoint, Done);
    session.wake_at(31);
    session.finish(Checkpoint, Retry);
    assert_eq!(session.step(&[Checkpoint]), Wait(Duration::from_millis(10)));
}

#[test]
fn a_new_control_version_clears_backoff_and_starts_a_fresh_round() {
    let mut session = Session::default();
    session.finish(Control, Retry);
    session.finish(Observe, Done);
    session.finish(Recheck, Retry);
    assert_eq!(
        session.step(&[Control, Observe, Recheck]),
        Wait(Duration::from_millis(10))
    );
    let newer = ControlVersion::new(2).expect("second command");
    let decide = |schedule: &DriveSchedule, ready: &[DriveAction]| {
        plan_drive(schedule, newer, ZERO, false, ready)
    };
    assert_eq!(decide(&session.schedule, &[Observe, Control]), Run(Control));
    session.schedule.record(newer, Control, Retry, ZERO);
    assert_eq!(
        decide(&session.schedule, &[Control]),
        Wait(Duration::from_millis(10))
    );
    assert_eq!(decide(&session.schedule, &[Observe]), Run(Observe));
    assert_eq!(decide(&session.schedule, &[Recheck]), Run(Recheck));
}

#[test]
fn nearest_deadline_limits_idle_and_transfer_waits_even_at_the_clock_boundary() {
    let mut session = Session::default();
    session.finish(Network, After(Duration::MAX));
    session.finish(Sharing, After(Duration::from_millis(40)));
    session.wake_at(0);
    for (millis, transferring, ready, delay) in [
        (0, false, &[][..], 1_000),
        (0, true, &[][..], 25),
        (0, false, &[Network], 1_000),
        (0, false, &[Network, Sharing], 40),
        (0, true, &[Network, Sharing], 25),
        (30, true, &[Network, Sharing], 10),
    ] {
        session.wake_at(millis);
        assert_eq!(
            plan_drive(
                &session.schedule,
                INITIAL,
                session.elapsed(),
                transferring,
                ready
            ),
            Wait(Duration::from_millis(delay))
        );
    }
    session.now = Duration::MAX;
    assert_eq!(session.step(&[Network]), Run(Network));
    session.finish(Network, Retry);
    assert_eq!(session.step(&[Network]), Wait(Duration::from_millis(10)));
}

#[test]
fn stopping_commits_are_bounded_despite_immediate_self_notifications() {
    let mut session = Session::default();
    let mut commits = 0;
    for millis in 0..60_000 {
        session.wake_at(millis);
        if session.step(&[Control]) == Run(Control) {
            commits += 1;
            session.finish(Control, Progress::Stopping.into());
            session.wake_at(millis);
            assert!(matches!(session.step(&[Control]), Wait(delay) if !delay.is_zero()));
        }
    }
    // 0, 10, 30, 70, 150, 310, 630 ms then once per second starting at 1270 ms.
    assert_eq!(commits, 66);
}

#[test]
fn a_new_stop_page_runs_immediately_and_resets_the_previous_backoff() {
    let mut session = Session::default();
    session.finish(Control, Progress::Stopping.into());
    session.wake_at(10);
    session.finish(Control, Progress::Paging.into());
    assert_eq!(session.step(&[Observe, Control]), Run(Control));
    session.finish(Control, Progress::Stopping.into());
    assert_eq!(session.step(&[Control]), Wait(Duration::from_millis(10)));
}

#[test]
fn finished_work_cannot_wake_itself_when_the_caller_offers_it_again() {
    let mut session = Session::default();
    session.finish(Observe, Done);
    session.finish(Sharing, Done);
    assert_eq!(
        session.step(&[Observe, Sharing]),
        Wait(Duration::from_secs(1))
    );
    session.wake_at(50);
    assert_eq!(session.step(&[Observe, Sharing]), Run(Observe));
}

#[test]
fn a_slow_call_does_not_consume_its_retry_delay_or_hide_an_overdue_observation() {
    let mut session = Session::default();
    let ready = [Observe, Checkpoint];
    assert_eq!(session.step(&ready), Run(Observe));
    session.now = Duration::from_secs(2);
    session.finish(Observe, Retry);
    assert_eq!(session.step(&[Observe]), Wait(Duration::from_millis(10)));
    assert_eq!(session.step(&ready), Run(Checkpoint));
    session.now = Duration::from_secs(3);
    session.finish(Checkpoint, Retry);
    assert_eq!(session.step(&ready), Wait(ZERO));
    session.wake_at(3_000);
    assert_eq!(session.step(&ready), Run(Observe));
    session.finish(Observe, Done);
    assert_eq!(session.step(&ready), Wait(Duration::from_millis(10)));
}

#[test]
fn changed_intent_resets_delays_without_forgetting_a_tied_turn() {
    let mut session = Session::default();
    session.finish(Sharing, Retry);
    session.wake_at(0);
    session.finish(Network, Retry);
    session.wake_at(0);
    session.finish(Recheck, Retry);
    let newer = ControlVersion::new(2).expect("second command");
    let ready = [Recheck, Network, Sharing, Observe];
    assert_eq!(
        plan_drive(&session.schedule, newer, ZERO, false, &ready),
        Run(Observe)
    );
    session.schedule.record(newer, Observe, Done, ZERO);
    assert_eq!(
        plan_drive(&session.schedule, newer, ZERO, false, &ready),
        Run(Sharing)
    );
}

#[test]
fn inconclusive_control_requires_backoff_while_a_new_action_can_start_now() {
    for (progress, outcome) in [
        (Progress::Idle, Retry),
        (Progress::Uncertain, Retry),
        (Progress::Stopping, Retry),
        (Progress::NotApplied, Retry),
        (Progress::Paging, More),
        (Progress::Applied, Done),
        (Progress::Drained, Done),
        (Progress::SelectionRequired, Done),
        (Progress::PauseRequired, Done),
    ] {
        assert_eq!(DriveOutcome::from(progress), outcome);
    }
}
