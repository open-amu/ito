//! A direct group relinquishes its own custody at join. A writer may
//! continue on the same registration after an ordinary playback failure.

use super::{ProfileError, Shared, StoreFailure, WorkerSlot};

impl WorkerSlot {
    // The outer result certifies the join. A normal return, even an
    // operation error, means the worker has given back its physical leases.
    fn join(self) -> Result<Result<(), ProfileError>, ProfileError> {
        match self {
            Self::Idle => Ok(Ok(())),
            Self::Stopping => Err(StoreFailure::Busy.into()),
            Self::Failed => Err(ProfileError::Thread),
            Self::Active(worker) => {
                worker.wake.close();
                worker.join.join().map_err(|_| ProfileError::Thread)
            }
        }
    }

    // A retired worker's operation belongs to its original grant. Only
    // failed custody or a terminal store error can block the next owner.
    pub(super) fn retire(self) -> Result<(), ProfileError> {
        match self.join()? {
            Err(error) if Shared::terminal(&error) => Err(error),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    pub(super) fn reap(&mut self) -> Result<(), ProfileError> {
        let Self::Active(worker) = self else {
            return Ok(());
        };
        if !worker.join.is_finished() {
            return Ok(());
        }
        // A direct group retires just as it would in the coordinator sweep.
        // Only a live writer reports its previous operation on the next open.
        let direct = worker.group.direct;
        let previous = std::mem::replace(self, Self::Failed);
        let result = if direct {
            previous.retire()?;
            Ok(())
        } else {
            previous.join()?
        };
        *self = Self::Idle;
        result
    }
}
