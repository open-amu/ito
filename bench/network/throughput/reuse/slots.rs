//! The v1 verifier copies one whole piece before the next disk job.
//! Keep the slot until that copy succeeds and remember consumed pieces.

mod tests;

use super::{Result, StoreFailure};

const PIECE: u64 = crate::MIB as u64;
const BLOCK: u64 = 16 << 10;
const PIECES: usize = 8192;
const CAPACITY: u64 = 128;

pub(super) fn verify() {
    tests::verify();
}

#[derive(Clone, Copy)]
enum Piece {
    Empty,
    Writing { slot: u64, blocks: u64 },
    Consumed,
}

/// The installed selection owns at most 128 live slots for 8192 pieces.
/// Detaching the only payload discards the entire mapping.
pub(super) struct Slots {
    pieces: Box<[Piece]>,
    free: Vec<u64>,
}

impl Slots {
    pub(super) fn new() -> Self {
        Self {
            pieces: vec![Piece::Empty; PIECES].into_boxed_slice(),
            free: (0..CAPACITY).rev().collect(),
        }
    }

    pub(super) fn write(
        &mut self,
        offset: u64,
        size: usize,
        copy: impl FnOnce(u64) -> Result<()>,
    ) -> Result<()> {
        let at = offset % PIECE;
        let mask = block_mask(at, size)?;
        let piece = self
            .pieces
            .get_mut(index(offset)?)
            .ok_or(StoreFailure::OutOfRange)?;
        let (slot, blocks) = match *piece {
            Piece::Consumed => return Err(StoreFailure::InvalidPlan),
            Piece::Writing { slot, blocks } => (slot, blocks),
            Piece::Empty => (*self.free.last().ok_or(StoreFailure::QuotaExceeded)?, 0),
        };
        if blocks & mask != 0 {
            return Err(StoreFailure::InvalidPlan);
        }
        let physical = base(slot)?
            .checked_add(at)
            .ok_or(StoreFailure::OutOfRange)?;
        copy(physical)?;
        if matches!(piece, Piece::Empty) {
            self.free.pop();
        }
        *piece = Piece::Writing {
            slot,
            blocks: blocks | mask,
        };
        Ok(())
    }

    pub(super) fn read(
        &mut self,
        offset: u64,
        size: usize,
        copy: impl FnOnce(u64) -> Result<()>,
    ) -> Result<()> {
        if !offset.is_multiple_of(PIECE) || size != PIECE as usize {
            return Err(StoreFailure::OutOfRange);
        }
        let piece = self
            .pieces
            .get_mut(index(offset)?)
            .ok_or(StoreFailure::OutOfRange)?;
        let Piece::Writing {
            slot,
            blocks: u64::MAX,
        } = *piece
        else {
            return Err(StoreFailure::Unavailable);
        };
        copy(base(slot)?)?;
        *piece = Piece::Consumed;
        self.free.push(slot);
        Ok(())
    }
}

fn index(offset: u64) -> Result<usize> {
    usize::try_from(offset / PIECE).map_err(|_| StoreFailure::OutOfRange)
}

fn base(slot: u64) -> Result<u64> {
    slot.checked_mul(PIECE).ok_or(StoreFailure::OutOfRange)
}

fn block_mask(at: u64, size: usize) -> Result<u64> {
    let length = u64::try_from(size).map_err(|_| StoreFailure::OutOfRange)?;
    if length == 0
        || !at.is_multiple_of(BLOCK)
        || !length.is_multiple_of(BLOCK)
        || at.checked_add(length).is_none_or(|end| end > PIECE)
    {
        return Err(StoreFailure::OutOfRange);
    }
    // A full piece covers all 64 bits. Starting from all ones avoids
    // shifting by the width of the integer for that case.
    Ok((u64::MAX >> ((PIECE - length) / BLOCK)) << (at / BLOCK))
}
