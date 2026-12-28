//! Only retirement can discard a failed final sample. The original
//! driver must independently attest its own audit failure and closure.

use super::{
    Binding, Closing, Halt, History, RetirementPause, SelectionStatus, ShutdownDriver, Stamp,
    StoreFailure, Task, WorkerError, resolve,
};
use ito_ports::{
    checkpoint::{RetirementProof, UnsealedWriter},
    session::DriverResolver,
};

impl Closing {
    // Only retirement transfers the claim to a fresh full scan. The
    // physical pause and flush still fence the old writer before close.
    pub(crate) fn flush_for_retirement(
        &mut self,
        task: &Task,
        flush: impl FnOnce(Binding) -> Result<(), WorkerError>,
    ) -> Result<(), WorkerError> {
        if !task.awaiting_pause_at_retirement(self.binding)
            && !matches!(task.selection(), Some(SelectionStatus::Pending(_)))
            && (!task.rechecking() || task.checkpoint_serial().is_some())
        {
            return Err(StoreFailure::StalePlan.into());
        }
        if matches!(self.halt, Halt::Paused) {
            flush(self.binding)?;
            let stamp = Stamp::from_task(task);
            self.halt = match RetirementPause::new(task, self.binding) {
                Some(pause) => Halt::DrainedPause(stamp, pause),
                None => Halt::Flushed(stamp),
            };
        }
        Ok(())
    }

    pub(crate) fn pause_for_retirement<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
        task: &Task,
    ) -> Result<bool, WorkerError> {
        match self.pause(drivers, history) {
            // Even the first flush can fail before a choice is installed.
            // This only requests a proof. The driver must still confirm
            // unsealed closure for this binding and the store checks grants.
            Err(WorkerError::Storage(StoreFailure::Unauthorized)) => {
                self.halt = Halt::Unsealed(Stamp::from_task(task));
                Ok(true)
            }
            result => result,
        }
    }

    pub(crate) fn retire<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
        task: &Task,
        flush: Result<(), WorkerError>,
    ) -> Result<RetirementProof, WorkerError> {
        match flush {
            Ok(()) => {}
            Err(WorkerError::Storage(StoreFailure::Unauthorized))
                if matches!(self.halt, Halt::Paused) && task.confirmed_selection().is_some() =>
            {
                self.halt = Halt::Unsealed(Stamp::from_task(task));
            }
            Err(error) => return Err(error),
        }
        // The visible group can disappear after capture or before the
        // first selection. Only the original driver can attest to that.
        if let Halt::DrainedPause(stamp, pause) = self.halt {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            match pause.close(driver, history) {
                Ok(proof) => self.halt = Halt::Retired(stamp, proof),
                Err(StoreFailure::Unauthorized) => self.halt = Halt::Unsealed(stamp),
                Err(error) => return Err(error.into()),
            }
        }
        if let Halt::Flushed(stamp) = self.halt {
            match self.close(drivers, history) {
                Ok((_, proof)) => return Ok(RetirementProof::Stopped(proof)),
                Err(WorkerError::Storage(StoreFailure::Unauthorized)) => {
                    self.halt = Halt::Unsealed(stamp);
                }
                Err(error) => return Err(error),
            }
        }
        if let Halt::Unsealed(stamp) = self.halt {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            let proof = UnsealedWriter::verify(driver, history, self.binding)?;
            self.halt = Halt::Retired(stamp, proof);
        }
        match self.halt {
            Halt::Retired(_, proof) => Ok(RetirementProof::Unsealed(proof)),
            Halt::Closed(_, proof) => Ok(RetirementProof::Stopped(proof)),
            Halt::Live
            | Halt::Paused
            | Halt::DrainedPause(..)
            | Halt::Flushed(_)
            | Halt::Unsealed(_) => Err(StoreFailure::InvalidPlan.into()),
        }
    }
}
