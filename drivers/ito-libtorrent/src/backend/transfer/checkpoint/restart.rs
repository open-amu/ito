//! Only the initial paused mapping may submit bytes from a checkpoint.
//! Retain one receipt until the next candidate, transfer, resume or change.

use super::{Live, ManagedWrite, Recheck, StoreFailure, failure};

#[derive(Clone, Copy)]
pub(in crate::backend::transfer) enum Restart {
    Fresh,
    Candidate(u32, Recheck),
    Retired,
}

impl Restart {
    pub(in crate::backend::transfer) fn retire(&mut self) {
        *self = Self::Retired;
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn restart_cursor(&mut self) -> Result<u32, StoreFailure> {
        let index = match self.restart {
            Restart::Retired => return Err(StoreFailure::StalePlan),
            Restart::Fresh => 0,
            Restart::Candidate(index, Recheck::Pending) => index,
            Restart::Candidate(index, Recheck::Verified | Recheck::Missing) => {
                index.checked_add(1).ok_or(StoreFailure::OutOfRange)?
            }
        };
        // Servicing disk work may settle the native submission. Only the
        // explicit poll in restart_piece consumes that result.
        self.inspect_selection(true)?;
        Ok(index)
    }

    pub(super) fn restart_piece(&mut self, index: u32) -> Result<Recheck, StoreFailure> {
        let previous = match self.restart {
            Restart::Retired => return Err(StoreFailure::StalePlan),
            Restart::Fresh => None,
            Restart::Candidate(last, result) if last == index => Some(result),
            Restart::Candidate(last, result) => {
                if last > index || result == Recheck::Pending {
                    return Err(StoreFailure::StalePlan);
                }
                None
            }
        };
        let snapshot = self.inspect_selection(true)?;
        let result = match previous {
            Some(Recheck::Pending) if !snapshot.idle => return Ok(Recheck::Pending),
            Some(Recheck::Pending) => {
                if self.verified_ingest(index, &snapshot).map_err(failure)? {
                    Recheck::Verified
                } else {
                    Recheck::Missing
                }
            }
            Some(result @ (Recheck::Verified | Recheck::Missing)) => return Ok(result),
            None => {
                if !snapshot.idle {
                    return Err(StoreFailure::Busy);
                }
                self.submit_candidate(index)?
            }
        };
        self.restart = Restart::Candidate(index, result);
        Ok(result)
    }

    fn submit_candidate(&mut self, index: u32) -> Result<Recheck, StoreFailure> {
        // A missing root and a short file both report Unavailable. The
        // root can return during the audit, so try one fresh copy. Check
        // the pins again if that copy fails before skipping this piece.
        let mut read = self.disk.read_candidate(index);
        if matches!(read, Err(StoreFailure::Unavailable)) {
            self.disk.check_pins()?;
            read = self.disk.read_candidate(index);
        }
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(StoreFailure::Unavailable) => {
                self.disk.check_pins()?;
                return Ok(Recheck::Missing);
            }
            Err(error) => return Err(error),
        };
        self.native
            .restart_piece(index, &bytes)
            .map_err(|error| failure(error.into()))?;
        Ok(Recheck::Pending)
    }
}
