//! A local inhibition cannot acknowledge a durable action. It is a safety
//! fence when a fresh observation or an authorization becomes unavailable.

use super::{
    Binding, Checkpoints, DriverResolver, Selection, SharingDriver, SharingStore, Task, WorkerError,
};
use crate::{routing::resolve, scheduler::Permit};
use ito_ports::store::History;

pub(super) enum After<T> {
    Observed(T),
    Inhibit(T),
}

impl<S: SharingStore, R: DriverResolver<Driver: SharingDriver> + ?Sized> Checkpoints<'_, S, R> {
    pub(super) fn sharing_turn<T>(
        &self,
        binding: Binding,
        run: impl FnOnce(&R::Driver, Task, Selection) -> Result<After<T>, WorkerError>,
    ) -> Result<T, WorkerError> {
        let session = binding.attempt.execution.session;
        let (permit, task, choice) = self.prepare_sharing(binding).inspect_err(|_| {
            // A newly quarantined writer cannot obtain a normal workspace.
            // Still attempt closure on its exact original driver.
            let _ = self.inhibit_unverified(binding);
        })?;
        let _binding_turn = permit.binding_turn(binding)?;
        let _admission = self.scheduler.begin_admission()?;
        let _turn = permit.driver_turn(session.instance)?;
        let driver = resolve(self.drivers, session)?;
        match run(driver, task, choice) {
            Ok(After::Observed(result)) => Ok(result),
            Ok(After::Inhibit(result)) => {
                driver.inhibit_sharing(self.history, binding)?;
                Ok(result)
            }
            Err(error) => {
                // Even failed closure must preserve the original commit
                // uncertainty. The host still needs a physical readback.
                let _ = driver.inhibit_sharing(self.history, binding);
                Err(error)
            }
        }
    }

    fn prepare_sharing(&self, binding: Binding) -> Result<(Permit, Task, Selection), WorkerError> {
        let task = self.task(binding.attempt.execution.task)?;
        if task.rechecking() {
            return Err(WorkerError::CheckpointRecheckRequired(binding));
        }
        let (permit, choice) = self.selection(&task, binding, false)?;
        Ok((permit, task, choice))
    }

    fn inhibit_unverified(&self, binding: Binding) -> Result<(), WorkerError> {
        let session = binding.attempt.execution.session;
        let permit = self
            .scheduler
            .urgent(size_of::<Binding>() + size_of::<History>())?;
        let _binding_turn = permit.binding_turn(binding)?;
        let _admission = self.scheduler.begin_admission()?;
        let _turn = permit.driver_turn(session.instance)?;
        let driver = resolve(self.drivers, session)?;
        Ok(driver.inhibit_sharing(self.history, binding)?)
    }
}
