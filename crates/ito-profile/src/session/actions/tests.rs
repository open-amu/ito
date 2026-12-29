//! Every page yields to new intent. A pending ticket has already had its
//! opportunity to wake the owner and needs no further delay.

use super::*;
use ito_domain::ControlVersion;

#[test]
fn both_pending_and_settled_pages_yield_to_control_without_a_timer() {
    use DriveAction::{Control, Recheck};
    let version = ControlVersion::INITIAL;
    let removed = ControlVersion::new(2).expect("new intent");
    for phase in [
        RecheckState::Waiting { piece_index: 1 },
        RecheckState::Advancing,
    ] {
        let mut schedule = DriveSchedule::default();
        let outcome = unfinished_recheck(phase).expect("more");
        schedule.record(version, Recheck, outcome, Duration::ZERO);
        let step = |schedule: &DriveSchedule, version, ready: &[DriveAction]| {
            plan_drive(schedule, version, Duration::ZERO, false, ready)
        };
        assert_eq!(
            step(&schedule, version, &[Recheck]),
            DriveStep::Wait(Duration::ZERO)
        );
        schedule.wake();
        assert_eq!(
            step(&schedule, version, &[Recheck]),
            DriveStep::Run(Recheck)
        );
        assert_eq!(
            step(&schedule, removed, &[Recheck, Control]),
            DriveStep::Run(Control)
        );
    }
}
