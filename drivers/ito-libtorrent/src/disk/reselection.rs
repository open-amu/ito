//! A change of mapping retires the old block coverage. Only the native
//! verifier may turn retained bytes back into evidence of possession.

mod exchange;
mod staged;

use super::{
    BLOCK, MAX_TARGETS, ManagedDisk, ManagedPayload, ManagedWrite, PayloadInstallation, Result,
    Routes, Selection, StoreFailure,
};
use staged::Staged;
use std::task::Poll;

pub(super) enum Mapping {
    Detached,
    Installed(Routes),
    Staging { next: Routes, staged: Staged },
    Rechecking { current: Routes, staged: Staged },
}

impl Mapping {
    pub(super) fn replaceable(&self) -> bool {
        match self {
            Self::Detached | Self::Installed(_) => true,
            Self::Staging { .. } | Self::Rechecking { .. } => false,
        }
    }

    // The previous routing table and bitmap should not outlive their
    // last candidate, even when the new selection stays active for days.
    fn replay(current: Routes, staged: Staged) -> Self {
        if staged.next().is_some() {
            Self::Rechecking { current, staged }
        } else {
            Self::Installed(current)
        }
    }

    pub(super) fn active(&self) -> Result<&Routes> {
        match self {
            Self::Installed(routes)
            | Self::Rechecking {
                current: routes, ..
            } => Ok(routes),
            Self::Detached | Self::Staging { .. } => Err(StoreFailure::Unauthorized),
        }
    }

    pub(super) fn writable(&self, piece: u64) -> Result<&Routes> {
        if let Self::Rechecking { staged, .. } = self
            && staged.contains(piece)
        {
            // Overwriting even a single block could mix two observations.
            return Err(StoreFailure::Unauthorized);
        }
        self.active()
    }
}

impl<W: ManagedWrite> ManagedDisk<W> {
    /// Physical coverage cheaply narrows the search. The owner still has
    /// to ask the original picker whether the whole piece passed its hash.
    pub(crate) fn next_candidate(&self, from: u32) -> Option<u32> {
        let width = self.manifest.piece_length() / BLOCK;
        let block = self
            .coverage
            .next_block(u64::from(from).checked_mul(width)?)?;
        u32::try_from(block / width).ok()
    }

    /// Enter only after the owner fences the old native session. No normal
    /// transfer may race copying from the old group to the boundary file.
    pub(crate) fn begin_reselection(&mut self, selection: &Selection) -> Result<()> {
        if selection.files().len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange);
        }
        let next = Routes::new(&self.manifest, selection)?;
        let previous = match std::mem::replace(&mut self.mapping, Mapping::Detached) {
            Mapping::Installed(previous) => previous,
            prior => {
                self.mapping = prior;
                return Err(StoreFailure::Unauthorized);
            }
        };
        self.mapping = Mapping::Staging {
            next,
            staged: Staged::new(previous, selection),
        };
        Ok(())
    }

    /// Called only for an old native `have` observation. Skip pieces with
    /// incomplete physical coverage or no intersection with the next group.
    pub(crate) fn try_stage_verified(
        &mut self,
        piece: u32,
        selection: &Selection,
    ) -> Result<Poll<bool>> {
        let Mapping::Staging { next, staged } = &mut self.mapping else {
            return Err(StoreFailure::Unauthorized);
        };
        if !staged.matches(selection) {
            return Err(StoreFailure::Unauthorized);
        }
        if u64::from(piece) >= self.manifest.piece_count() {
            return Err(StoreFailure::OutOfRange);
        }
        if !next.selects(piece.into()) {
            return Ok(Poll::Ready(false));
        }
        staged.save(piece, &self.coverage, &mut self.writer, self.boundary_index)
    }

    /// Only before requesting a picker reset. Even a torn copy touches
    /// boundary slots that the still-installed group reads from payloads.
    /// Discarding all candidates leaves that group's coverage intact.
    pub(crate) fn cancel_reselection(&mut self, selection: &Selection) -> Result<()> {
        match std::mem::replace(&mut self.mapping, Mapping::Detached) {
            Mapping::Staging { staged, .. } if staged.matches(selection) => {
                // The old pins never changed. A new audit could fail on the
                // same busy stamp. Restoring routes cannot clear a writeback
                // failure latched by the writer for later transfers and flushes.
                self.mapping = Mapping::Installed(staged.into_previous());
                Ok(())
            }
            prior => {
                self.mapping = prior;
                Err(StoreFailure::Unauthorized)
            }
        }
    }

    /// The old picker must already have relinquished all its pieces. An
    /// installation error retires both groups and keeps transfers fenced.
    pub(crate) fn try_reinstall(
        &mut self,
        selection: &Selection,
        payloads: W::Payload,
    ) -> Result<PayloadInstallation<W::Payload>> {
        let (next, staged) = match std::mem::replace(&mut self.mapping, Mapping::Detached) {
            Mapping::Staging { next, staged }
                if staged.matches(selection) && payloads.matches(selection.files()) =>
            {
                (next, staged)
            }
            prior => {
                self.mapping = prior;
                payloads.close()?;
                return Err(StoreFailure::Unauthorized);
            }
        };
        let result = self.writer.try_install_payloads(payloads)?;
        self.mapping = match result {
            PayloadInstallation::Pending(_) => Mapping::Staging { next, staged },
            PayloadInstallation::Installed => {
                self.coverage = Default::default();
                Mapping::replay(next, staged)
            }
        };
        Ok(result)
    }

    pub(crate) fn next_staged(&self) -> Option<u32> {
        match &self.mapping {
            Mapping::Rechecking { staged, .. } => staged.next(),
            Mapping::Detached | Mapping::Installed(_) | Mapping::Staging { .. } => None,
        }
    }

    /// A pending read preserves the fence. Only completed bytes can be
    /// submitted to the picker for rehashing, never for ordinary reads.
    pub(crate) fn try_read_staged(&mut self, piece: u32) -> Result<Poll<Vec<u8>>> {
        match std::mem::replace(&mut self.mapping, Mapping::Detached) {
            Mapping::Rechecking {
                current,
                mut staged,
            } => {
                let result = staged.read(piece, &mut self.writer, self.boundary_index);
                self.mapping = Mapping::replay(current, staged);
                result
            }
            prior => {
                self.mapping = prior;
                Err(StoreFailure::Unauthorized)
            }
        }
    }
}
