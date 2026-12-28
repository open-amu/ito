//! Only retirement can discard a failed final sample. The original
//! driver must independently attest its own audit failure and closure.

use super::{
    Closing, Halt, History, ShutdownDriver, Stamp, StoreFailure, Task, WorkerError, resolve,
};
use ito_ports::{
    checkpoint::{RetirementProof, UnsealedWriter},
    session::DriverResolver,
};

impl Closing {
    pub(crate) fn pause_for_retirement<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
        task: &Task,
    ) -> Result<bool, WorkerError> {
        match self.pause(drivers, history) {
            Err(WorkerError::Storage(StoreFailure::Unauthorized))
                if task.confirmed_selection().is_some() =>
            {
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
        if let Halt::Unsealed(stamp) = self.halt {
            let driver = resolve(drivers, self.binding.attempt.execution.session)?;
            let proof = UnsealedWriter::verify(driver, history, self.binding)?;
            self.halt = Halt::Retired(stamp, proof);
        }
        if let Halt::Retired(_, proof) = self.halt {
            return Ok(RetirementProof::Unsealed(proof));
        }
        Ok(RetirementProof::Stopped(self.close(drivers, history)?.1))
    }
}
