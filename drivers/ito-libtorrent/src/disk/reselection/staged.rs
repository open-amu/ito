//! Keep common files in place. Only retiring payload slices have to move
//! before the old pins close. Their absolute boundary slots are unused.

use ito_domain::{FileId, Selection};
use ito_ports::{files::ManagedWrite, store::StoreFailure};
use std::task::Poll;

use crate::disk::{
    Result,
    coverage::Coverage,
    routing::{Destination, Routes},
};

/// One ephemeral bitmap per switch (at most 256 KiB). Dropping the mapping
/// invalidates all staged bytes, including bytes left in the boundary file.
pub(in crate::disk) struct Staged {
    previous: Routes,
    selection: Selection,
    pieces: Vec<u64>,
    cursor: usize,
    path_retries: u8,
}

const BITS: u64 = u64::BITS as u64;
// With the owner's 10 ms exponential backoff, seven retries span
// just over a second. A missing file must not cost this per piece.
const PATH_RETRIES: u8 = 7;
// Keep the original small-piece transfer size for a retiring extent.
const COPY_BYTES: usize = 4 << 20;

impl Staged {
    pub(super) fn new(previous: Routes, selection: &Selection) -> Self {
        let count = selection.manifest().piece_count();
        Self {
            previous,
            selection: selection.clone(),
            pieces: vec![0; count.div_ceil(BITS) as usize],
            cursor: 0,
            path_retries: PATH_RETRIES,
        }
    }

    pub(super) fn matches(&self, selection: &Selection) -> bool {
        self.selection == *selection
    }

    pub(super) fn into_previous(self) -> Routes {
        self.previous
    }

    pub(super) fn next(&self) -> Option<u32> {
        let (slot, word) = self
            .pieces
            .iter()
            .enumerate()
            .skip(self.cursor)
            .find(|(_, word)| **word != 0)?;
        u32::try_from(slot)
            .ok()?
            .checked_mul(u64::BITS)?
            .checked_add(word.trailing_zeros())
    }

    pub(super) fn contains(&self, piece: u64) -> bool {
        self.pieces
            .get((piece / BITS) as usize)
            .is_some_and(|word| word & (1 << (piece % BITS)) != 0)
    }

    fn removed(&self, file: FileId) -> bool {
        self.selection
            .files()
            .binary_search_by_key(&file.get(), |selected| selected.get())
            .is_err()
    }

    pub(super) fn save(
        &mut self,
        piece: u32,
        coverage: &Coverage,
        writer: &mut impl ManagedWrite,
        boundary: usize,
    ) -> Result<Poll<bool>> {
        let index = u64::from(piece);
        if self.contains(index) {
            return Err(StoreFailure::InvalidPlan);
        }
        let transfer = self.previous.piece(piece)?;
        for slice in transfer.slices() {
            if slice.destination != Destination::Padding && !coverage.includes(slice.absolute) {
                return Ok(Poll::Ready(false));
            }
        }
        for slice in transfer.slices() {
            if let Destination::Payload(file) = slice.destination
                && self.removed(file)
            {
                let length = slice.buffer.len();
                let mut buffer = vec![0; length.min(COPY_BYTES)];
                for offset in (0..length).step_by(COPY_BYTES) {
                    let bytes = &mut buffer[..(length - offset).min(COPY_BYTES)];
                    let read = read_pinned(writer, |writer| {
                        writer.read_payload_at(file, slice.offset + offset as u64, bytes)
                    })?;
                    if read.is_pending() {
                        return Ok(Poll::Pending);
                    }
                    writer.write_boundary_at(
                        boundary,
                        slice.absolute.start + offset as u64,
                        bytes,
                    )?;
                }
            }
        }
        // A failed copy can leave partial bytes but never a candidate.
        self.pieces[(index / BITS) as usize] |= 1 << (index % BITS);
        Ok(Poll::Ready(true))
    }

    pub(super) fn read(
        &mut self,
        piece: u32,
        writer: &mut impl ManagedWrite,
        boundary: usize,
    ) -> Result<Poll<Vec<u8>>> {
        let index = u64::from(piece);
        if !self.contains(index) {
            return Err(StoreFailure::Unauthorized);
        }
        let read = read_pinned(writer, |writer| self.load(piece, writer, boundary));
        // After reset this turn only reads. Contention can wait under
        // the same fence without repeating a copy or native submission.
        if matches!(read, Ok(Poll::Pending) | Err(StoreFailure::Busy)) {
            return Ok(Poll::Pending);
        }
        // A move or an extra link can deny every remaining piece.
        // Retry the same read on the original pins, which must check
        // identity again after the failure. Never reuse partial bytes.
        if matches!(read, Err(StoreFailure::Unauthorized))
            && let Some(left) = self.path_retries.checked_sub(1)
        {
            self.path_retries = left;
            return Ok(Poll::Pending);
        }
        self.pieces[(index / BITS) as usize] &= !(1 << (index % BITS));
        // No insertions are possible after installation. Advance past
        // empty words once even for millions of consecutive candidates.
        while self.pieces.get(self.cursor) == Some(&0) {
            self.cursor += 1;
        }
        read
    }

    fn load(&self, piece: u32, writer: &mut impl ManagedWrite, boundary: usize) -> Result<Vec<u8>> {
        let transfer = self.previous.piece(piece)?;
        let mut bytes = vec![0; transfer.byte_count()];
        // A cached path check could expire on a native disk ticket
        // after submission. Detect drift while the read can still wait.
        for slice in transfer.slices() {
            let target = &mut bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => {}
                Destination::Payload(file) if !self.removed(file) => {
                    writer.invalidate_payload_audit(file);
                    writer.read_payload_at(file, slice.offset, target)?;
                }
                Destination::Payload(_) | Destination::Boundary => {
                    writer.invalidate_boundary_audit(boundary);
                    writer.read_boundary_at(boundary, slice.absolute.start, target)?;
                }
            }
        }
        Ok(bytes)
    }
}

// The root may already have returned by the time we audit. Allow one
// fresh read in that case. A persistent short read must still fail.
fn read_pinned<W: ManagedWrite, T>(
    writer: &mut W,
    mut read: impl FnMut(&mut W) -> Result<T>,
) -> Result<Poll<T>> {
    let result = match read(writer) {
        Err(StoreFailure::Unavailable) => match writer.check_pins() {
            Err(StoreFailure::Unavailable | StoreFailure::Busy) => return Ok(Poll::Pending),
            Err(StoreFailure::Unauthorized) if writer.is_lease_pending() => {
                return Ok(Poll::Pending);
            }
            Ok(()) => read(writer),
            Err(_) => return Err(StoreFailure::Unavailable),
        },
        result => result,
    };
    // A displaced root can deny every piece while the group is
    // intact. Wait on the same candidate on either side of reset.
    if matches!(result, Err(StoreFailure::Unauthorized | StoreFailure::Busy))
        && writer.is_lease_pending()
    {
        return Ok(Poll::Pending);
    }
    result.map(Poll::Ready)
}
