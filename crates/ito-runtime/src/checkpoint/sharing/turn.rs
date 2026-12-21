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
        // Take the turn before the first read. A checkpoint committed
        // during preparation would otherwise look like a lost authority.
        let mut permit = self
            .scheduler
            .ordinary(size_of::<Task>())
            .inspect_err(|_| {
                let _ = self.inhibit_unverified(binding);
            })?;
        let mut turn = permit.binding_turn(binding)?;
        let (task, choice) = match self.prepare_sharing(turn.permit(), binding) {
            Ok(prepared) => prepared,
            Err(error) => {
                // A newly quarantined writer cannot obtain a normal workspace.
                // Still attempt closure using the urgent lane.
                drop(turn);
                drop(permit);
                let _ = self.inhibit_unverified(binding);
                return Err(error);
            }
        };
        let _admission = self.scheduler.begin_admission()?;
        let _turn = turn.permit().driver_turn(session.instance)?;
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

    fn prepare_sharing(
        &self,
        permit: &mut Permit,
        binding: Binding,
    ) -> Result<(Task, Selection), WorkerError> {
        let task = self.task(binding.attempt.execution.task)?;
        if task.rechecking() {
            return Err(WorkerError::CheckpointRecheckRequired(binding));
        }
        let choice = self.load_selection(permit, &task, binding, false)?;
        Ok((task, choice))
    }

    fn inhibit_unverified(&self, binding: Binding) -> Result<(), WorkerError> {
        let session = binding.attempt.execution.session;
        let mut permit = self
            .scheduler
            .urgent(size_of::<Binding>() + size_of::<History>())?;
        let mut turn = permit.binding_turn(binding)?;
        let _admission = self.scheduler.begin_admission()?;
        let _turn = turn.permit().driver_turn(session.instance)?;
        let driver = resolve(self.drivers, session)?;
        Ok(driver.inhibit_sharing(self.history, binding)?)
    }
}
