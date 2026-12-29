//! The paused submission itself is the only exemption from writing. Dropping
//! the receipt or clearing a rejected piece must end that exemption too.

mod page;

use super::{Live, ManagedWrite, StoreFailure, failure};
use crate::disk::ManagedDisk;
use ito_lt_sys::DiskWaiter;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(in crate::backend::transfer) enum Restart {
    Fresh,
    Hashing(u32),
    // A clear can arrive before the host polls for the final verdict.
    Cleared(u32),
    Settled { index: u32, missing: bool },
    Retired,
}

impl Restart {
    pub(in crate::backend::transfer) fn retire(&mut self) {
        *self = Self::Retired;
    }

    pub(in crate::backend::transfer) fn clear(&mut self, piece: u64) {
        if let Self::Hashing(index) = *self
            && u64::from(index) == piece
        {
            *self = Self::Cleared(index);
        }
    }

    pub(in crate::backend::transfer) fn write<W: ManagedWrite>(
        &self,
        disk: &mut ManagedDisk<W>,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), StoreFailure> {
        match *self {
            Self::Hashing(index) => disk.write_candidate(index, offset, bytes),
            Self::Fresh | Self::Cleared(_) | Self::Settled { .. } | Self::Retired => {
                disk.write(offset, bytes)
            }
        }
    }

    fn cursor(self) -> Result<u32, StoreFailure> {
        match self {
            Self::Fresh => Ok(0),
            Self::Hashing(index) | Self::Cleared(index) => Ok(index),
            Self::Settled { index, .. } => index.checked_add(1).ok_or(StoreFailure::OutOfRange),
            Self::Retired => Err(StoreFailure::StalePlan),
        }
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn restart_cursor(&mut self) -> Result<u32, StoreFailure> {
        let index = self.restart.cursor()?;
        // Servicing tickets alone cannot consume the picker's verdict.
        self.inspect_selection(true)?;
        Ok(index)
    }

    // The native exchange wakes every waiter on publication. This local
    // observer never takes a signal from the owner's background watcher.
    fn poll_hash(
        &mut self,
        index: u32,
        waiter: &mut DiskWaiter,
        deadline: Instant,
    ) -> Result<Option<bool>, StoreFailure> {
        // Final hash completion publishes no disk request. Bound the wait
        // for that observation too, even on a completely quiet disk.
        const OBSERVE: Duration = Duration::from_micros(50);
        loop {
            let snapshot = self.inspect_selection(true)?;
            if snapshot.idle {
                self.restart.clear(index.into());
                return self
                    .verified_ingest(index, &snapshot)
                    .map(Some)
                    .map_err(failure);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            waiter
                .wait(left.min(OBSERVE))
                .map_err(|error| failure(error.into()))?;
        }
    }

    fn submit_candidate(&mut self, index: u32) -> Result<bool, StoreFailure> {
        // A missing root and a short read can both report Unavailable.
        // When length was unknown or changed after inspection, retry the
        // same copy on the original pins before accepting a short read.
        let mut read = self.disk.read_candidate(index);
        if matches!(read, Err(StoreFailure::Unavailable)) {
            self.disk.check_pins()?;
            read = self.disk.read_candidate(index);
        }
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(StoreFailure::Unavailable) => {
                self.disk.check_pins()?;
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        self.native
            .restart_piece(index, &bytes)
            .map_err(|error| failure(error.into()))?;
        self.restart = Restart::Hashing(index);
        Ok(true)
    }
}
