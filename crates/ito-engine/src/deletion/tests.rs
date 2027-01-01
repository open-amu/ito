//! Every observation after a restart must have a single conservative result.
use super::reconcile_deletion;
use ito_ports::deletion::{DeletionLocation as L, DeletionPhase::*};

#[test]
fn only_an_acknowledged_erase_with_a_fresh_absence_can_report_removal() {
    let columns = [L::Original, L::Isolated, L::Absent, L::Conflict];
    for (phase, expected) in [
        (Pending, [Isolating, Skipped, Skipped, Skipped]),
        (Isolating, [Skipped, Isolated, Skipped, Skipped]),
        (Isolated, [Skipped, Erasing, Skipped, Skipped]),
        (Erasing, [Skipped, Skipped, Unknown, Skipped]),
    ] {
        for (location, next) in columns.into_iter().zip(expected) {
            assert_eq!(reconcile_deletion(phase, location, false), Some(next));
            let confirmed = if (phase, location) == (Erasing, L::Absent) {
                Removed
            } else {
                next
            };
            assert_eq!(reconcile_deletion(phase, location, true), Some(confirmed));
        }
    }
    for phase in [Removed, Skipped, Unknown] {
        for location in columns {
            for ack in [true, false] {
                assert_eq!(reconcile_deletion(phase, location, ack), None);
            }
        }
    }
}
