//! Only complete transfers authorize rehashing. A flat bitmap over all
//! possible blocks would charge every complete piece for all its blocks.

mod partial;
#[cfg(test)]
mod tests;

use super::{BLOCK, FileManifest, MAX_PIECE_LENGTH, MAX_PIECES};
use partial::Partial;
use std::{collections::BTreeMap, ops::Range};

const BITS: u32 = u64::BITS;
const _: () = assert!(MAX_PIECES <= u32::MAX as u64);
const _: () = assert!(MAX_PIECE_LENGTH.div_ceil(BLOCK) <= u16::MAX as u64);

/// The piece bitmap costs at most 256 KiB. Keep block detail only for
/// pieces with holes. A failed write counts as activity even with no bits.
pub(super) struct Coverage {
    width: u64,
    total: u64,
    touched: bool,
    complete: Box<[u64]>,
    partial: BTreeMap<u32, Partial>,
}

impl Coverage {
    pub(super) fn new(manifest: &FileManifest) -> Self {
        let words = manifest.piece_count().div_ceil(u64::from(BITS));
        Self {
            width: manifest.piece_length(),
            total: manifest.total_bytes(),
            touched: false,
            complete: vec![0; words as usize].into_boxed_slice(),
            partial: BTreeMap::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.touched = false;
        self.complete.fill(0);
        self.partial.clear();
    }

    pub(super) fn has_data(&self) -> bool {
        self.touched
    }

    /// Search no farther than the first partial piece. The picker must
    /// still confirm possession before any candidate can be staged.
    pub(super) fn next_piece(&self, from: u32) -> Option<u32> {
        let partial = self.partial.range(from..).next().map(|(&piece, _)| piece);
        let first = (from / BITS) as usize;
        let stop = partial.map_or(self.complete.len(), |index| (index / BITS) as usize + 1);
        for slot in first..stop {
            let mut word = self.complete[slot];
            if slot == first {
                word &= u64::MAX << (from % BITS);
            }
            if word != 0 {
                let found = slot as u32 * BITS + word.trailing_zeros();
                return Some(partial.map_or(found, |index| index.min(found)));
            }
        }
        partial
    }

    /// Routes has already checked this nonempty, single-piece span.
    /// Every piece owns a new block grid, including sub-block pieces.
    fn blocks(&self, bytes: Range<u64>, include_tail: bool) -> (u32, Range<u16>) {
        debug_assert!(bytes.start < bytes.end && bytes.end <= self.total);
        let piece = bytes.start / self.width;
        let origin = piece * self.width;
        let end = bytes.end - origin;
        debug_assert!(end <= self.width);
        let first = (bytes.start - origin) / BLOCK;
        let last = if include_tail {
            end.div_ceil(BLOCK)
        } else {
            end / BLOCK
        };
        (piece as u32, first as u16..last as u16)
    }

    pub(super) fn includes(&self, bytes: Range<u64>) -> bool {
        let (piece, blocks) = self.blocks(bytes, true);
        self.complete[(piece / BITS) as usize] & (1 << (piece % BITS)) != 0
            || self.partial.get(&piece).is_some_and(|p| p.includes(blocks))
    }

    /// Revoke all touched blocks before attempting the first physical byte.
    pub(super) fn revoke(&mut self, bytes: Range<u64>) {
        self.touched = true;
        let (piece, blocks) = self.blocks(bytes, true);
        self.update(piece, blocks, false);
    }

    /// At a file boundary, the last shared block still needs the next
    /// slice. Only the final validated slice may finish a short block.
    pub(super) fn grant(&mut self, bytes: Range<u64>, last: bool) {
        self.touched = true;
        let (piece, blocks) = self.blocks(bytes, last);
        if !blocks.is_empty() {
            self.update(piece, blocks, true);
        }
    }

    fn update(&mut self, piece: u32, blocks: Range<u16>, grant: bool) {
        let length = self.width.min(self.total - self.width * u64::from(piece));
        let limit = length.div_ceil(BLOCK) as u16;
        let word = &mut self.complete[(piece / BITS) as usize];
        let bit = 1 << (piece % BITS);
        let was_full = *word & bit != 0;
        if was_full && grant {
            return;
        }
        if !grant && !was_full && !self.partial.contains_key(&piece) {
            return;
        }
        *word &= !bit;
        let covered = if blocks == (0..limit) {
            if grant { limit } else { 0 }
        } else {
            self.partial
                .entry(piece)
                .or_insert_with(|| Partial::new(was_full, limit))
                .update(blocks, grant, limit)
        };
        if covered == 0 || covered == limit {
            self.partial.remove(&piece);
            if covered == limit {
                *word |= bit;
            }
        }
    }
}
