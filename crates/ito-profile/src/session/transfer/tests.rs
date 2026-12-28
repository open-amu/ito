//! A disk interruption cannot grant write or checkpoint authority.
//! It only chooses whether the current binding may start retirement.

use super::*;

#[test]
fn only_a_failed_worker_waits_for_new_intent_after_output_space_runs_out() {
    use Transfer::*;
    for before in [Idle, Active, WaitingForFiles, WaitingForSpace, Interrupted] {
        assert_eq!(before.after_output_full(Ok(false)), Ok(before));
        assert_eq!(
            before.after_output_full(Err(DriverError::Closed)),
            Err(ProfileError::Driver(DriverError::Closed))
        );
        for proof in [
            Ok(true),
            Err(DriverError::Storage(StoreFailure::Unavailable)),
        ] {
            let held = before.after_output_full(proof).expect("failed worker");
            assert_eq!(held, WaitingForSpace);
            assert!(!held.retire(Desired::Run, true));
            assert!(held.retire(Desired::Run, false));
            for full in [false, true] {
                assert!(held.retire(Desired::Paused, full));
                assert!(!held.retire(Desired::Removed, full));
            }
        }
        if before != WaitingForSpace {
            for full in [false, true] {
                assert_eq!(before.retire(Desired::Run, full), before == Interrupted);
            }
        }
    }
}
