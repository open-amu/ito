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
        // The visible group can disappear after capture or before the
        // first selection. Only the original driver can attest to that.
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
            Halt::Live | Halt::Paused | Halt::Flushed(_) | Halt::Unsealed(_) => {
                Err(StoreFailure::InvalidPlan.into())
            }
        }
    }
}
