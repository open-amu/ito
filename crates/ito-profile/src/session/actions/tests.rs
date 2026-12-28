//! A pending hash must leave time for the native worker. New intent
//! can preempt the poll. Settled candidates need no additional delay.

use super::*;
use ito_domain::ControlVersion;

#[test]
fn an_unfinished_hash_yields_briefly_and_new_intent_still_preempts_the_poll() {
    use DriveAction::{Control, Recheck};
    let mut schedule = DriveSchedule::default();
    let version = ControlVersion::INITIAL;
    let pending = RecheckState::Waiting { piece_index: 1 };
    let outcome = unfinished_recheck(pending).expect("pending");
    schedule.record(version, Recheck, outcome, Duration::ZERO);
    schedule.wake();

    let delay = Duration::from_millis(1);
    assert_eq!(
        plan_drive(&schedule, version, Duration::ZERO, false, &[Recheck]),
        DriveStep::Wait(delay)
    );
    assert_eq!(
        plan_drive(&schedule, version, delay, false, &[Recheck]),
        DriveStep::Run(Recheck)
    );
    let removed = ControlVersion::new(2).expect("new intent");
    assert_eq!(
        plan_drive(
            &schedule,
            removed,
            Duration::ZERO,
            false,
            &[Recheck, Control]
        ),
        DriveStep::Run(Control)
    );

    let settled = unfinished_recheck(RecheckState::Advancing).expect("settled");
    schedule.record(version, Recheck, settled, delay);
    assert_eq!(
        plan_drive(&schedule, version, delay, false, &[Recheck]),
        DriveStep::Wait(Duration::ZERO)
    );
    schedule.wake();
    assert_eq!(
        plan_drive(&schedule, version, delay, false, &[Recheck]),
        DriveStep::Run(Recheck)
    );
}
