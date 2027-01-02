//! A disk interruption cannot grant write or checkpoint authority.
//! It only chooses whether the current binding may start retirement.

use super::*;

#[test]
fn only_a_failed_worker_waits_for_new_intent_after_output_space_runs_out() {
    use Transfer::*;
    for before in [
        Idle,
        Active,
        WaitingForFiles,
        WaitingForSpace,
        Interrupted,
        Damaged,
    ] {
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
                assert_eq!(
                    before.retire(Desired::Run, full),
                    matches!(before, Interrupted | Damaged)
                );
            }
        }
    }
}

#[test]
fn a_damaged_picker_must_retire_except_on_removal_which_still_requires_a_stop() {
    for full in [false, true] {
        assert!(Transfer::Damaged.retire(Desired::Run, full));
        assert!(Transfer::Damaged.retire(Desired::Paused, full));
        assert!(!Transfer::Damaged.retire(Desired::Removed, full));
    }
}

impl SessionWorker<'_> {
    pub(in crate::session) fn inject_output_full(
        &mut self,
        control_version: ito_domain::ControlVersion,
        binding: Option<Binding>,
    ) -> Result<(), ProfileError> {
        use ito_ports::network::NetworkDriver;
        let Some(binding) = binding else {
            return Ok(());
        };
        if self
            .shared
            .output_full
            .lock()
            .expect("output fault")
            .take_if(|target| *target == self.task_id)
            .is_some()
        {
            self.hold = Hold::Space(control_version, self.hold.local());
            self.sharing = None;
            self.transfer = self.transfer.after_output_full(Ok(true))?;
            self.driver.inhibit_network(binding);
            self.network.invalidate();
        }
        Ok(())
    }
}
