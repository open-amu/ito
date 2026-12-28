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

/// One ephemeral bitmap per switch (at most 128 KiB). Dropping the mapping
/// invalidates all staged bytes, including bytes left in the boundary file.
pub(in crate::disk) struct Staged {
    previous: Routes,
    selection: Selection,
    pieces: Vec<u64>,
    cursor: usize,
}

const BITS: u64 = u64::BITS as u64;

impl Staged {
    pub(super) fn new(previous: Routes, selection: &Selection) -> Self {
        let count = selection.manifest().piece_count();
        Self {
            previous,
            selection: selection.clone(),
            pieces: vec![0; count.div_ceil(BITS) as usize],
            cursor: 0,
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
                let mut bytes = vec![0; slice.buffer.len()];
                let read = writer.read_payload_at(file, slice.offset, &mut bytes);
                if missing_root(&read, writer) {
                    return Ok(Poll::Pending);
                }
                read?;
                writer.write_boundary_at(boundary, slice.absolute.start, &bytes)?;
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
        let read = self.load(piece, writer, boundary);
        if missing_root(&read, writer) {
            return Ok(Poll::Pending);
        }
        self.pieces[(index / BITS) as usize] &= !(1 << (index % BITS));
        // No insertions are possible after installation. Advance past
        // empty words once even for a million consecutive candidates.
        while self.pieces.get(self.cursor) == Some(&0) {
            self.cursor += 1;
        }
        read.map(Poll::Ready)
    }

    fn load(&self, piece: u32, writer: &mut impl ManagedWrite, boundary: usize) -> Result<Vec<u8>> {
        let transfer = self.previous.piece(piece)?;
        let mut bytes = vec![0; transfer.len()];
        for slice in transfer.slices() {
            let target = &mut bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => {}
                Destination::Payload(file) if !self.removed(file) => {
                    writer.read_payload_at(file, slice.offset, target)?;
                }
                Destination::Payload(_) | Destination::Boundary => {
                    writer.read_boundary_at(boundary, slice.absolute.start, target)?;
                }
            }
        }
        Ok(bytes)
    }
}

// A short read is also Unavailable. Only an independent failure to
// reach the pinned group can defer a read. Never retry a failed write.
fn missing_root<T>(read: &Result<T>, writer: &impl ManagedWrite) -> bool {
    matches!(read, Err(StoreFailure::Unavailable))
        && writer.check_pins() == Err(StoreFailure::Unavailable)
}
