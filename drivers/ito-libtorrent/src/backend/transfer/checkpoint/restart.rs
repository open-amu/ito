//! The paused submission itself is the only exemption from writing. Dropping
//! the receipt or clearing a rejected piece must end that exemption too.

mod page;

use super::{Live, ManagedWrite, StoreFailure, failure};
use crate::disk::ManagedDisk;
use ito_lt_sys::DiskWaiter;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::backend::transfer) struct Restart {
    pub(in crate::backend::transfer) submission: Submission,
    cursor: super::RecheckCursor,
    // One bit per piece from this paused picker only. No reader can use
    // this observation without current native possession and a read alert.
    verified: Vec<u64>,
    // Only members admitted by a full-file picker observation. Bounded
    // by the installed selection, discarded on resume or reselection.
    opened: std::collections::BTreeMap<u64, std::ops::Range<u64>>,
}

#[derive(Clone, Copy, Default)]
pub(in crate::backend::transfer) enum Submission {
    #[default]
    Fresh,
    Hashing(u32),
    // A clear can arrive before the host polls for the final verdict.
    Cleared(u32),
    Settled {
        index: u32,
        missing: bool,
    },
    Retired,
}

impl Restart {
    pub(in crate::backend::transfer) fn admit(
        &mut self,
        file: ito_domain::FileId,
        pieces: std::ops::Range<u64>,
    ) {
        self.opened.insert(file.get(), pieces);
    }

    pub(in crate::backend::transfer) fn opened(&self, file: ito_domain::FileId) -> bool {
        self.opened.contains_key(&file.get())
    }

    pub(in crate::backend::transfer) fn retire(&mut self) {
        *self = Self {
            submission: Submission::Retired,
            ..Self::default()
        };
    }

    pub(in crate::backend::transfer) fn clear(&mut self, piece: u64) {
        if let Submission::Hashing(index) = self.submission
            && u64::from(index) == piece
        {
            self.submission = Submission::Cleared(index);
        }
        // A later clear can also revoke a settled result. Replaying its
        // page must not reinstate it or any file relying on a shared edge.
        let mask = 1 << (piece % 64);
        if let Some(word) = self.verified.get_mut(piece as usize / 64)
            && *word & mask != 0
        {
            *word &= !mask;
            self.opened.retain(|_, span| !span.contains(&piece));
            if let Submission::Settled { index, missing } = &mut self.submission
                && u64::from(*index) == piece
            {
                *missing = true;
            }
        }
    }

    pub(in crate::backend::transfer) fn write<W: ManagedWrite>(
        &self,
        disk: &mut ManagedDisk<W>,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), StoreFailure> {
        match self.submission {
            Submission::Hashing(index) => disk.write_candidate(index, offset, bytes),
            Submission::Fresh
            | Submission::Cleared(_)
            | Submission::Settled { .. }
            | Submission::Retired => disk.write(offset, bytes),
        }
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend::transfer) fn scanned(&self, index: u32) -> bool {
        self.restart
            .verified
            .get(index as usize / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    pub(super) fn restart_cursor(&mut self) -> Result<super::RecheckCursor, StoreFailure> {
        if matches!(self.restart.submission, Submission::Retired) {
            return Err(StoreFailure::StalePlan);
        }
        // Servicing tickets alone cannot consume the picker's verdict.
        self.inspect_selection(true)?;
        Ok(self.restart.cursor.clone())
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
        self.restart.submission = Submission::Hashing(index);
        Ok(true)
    }
}
