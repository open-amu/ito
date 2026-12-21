//! Sparse files can return zeros from holes. Rehashing may touch only blocks
//! fully transferred by this writer, regardless of piece verification.

use std::{collections::BTreeMap, ops::Range};

use super::BLOCK;

// One 4 KiB page covers 512 MiB. The layout limit bounds the map to 8192
// entries even for writes scattered throughout the entire address space.
const WORDS: usize = 512;
const BITS: u64 = u64::BITS as u64;

#[derive(Default)]
pub(super) struct Coverage {
    pages: BTreeMap<u64, Box<[u64; WORDS]>>,
}

fn position(block: u64) -> (u64, usize, u64) {
    let word = block / BITS;
    (
        word / WORDS as u64,
        (word % WORDS as u64) as usize,
        1 << (block % BITS),
    )
}

impl Coverage {
    pub(super) fn has_data(&self) -> bool {
        // Even a page with no live bits records a possible partial write.
        !self.pages.is_empty()
    }

    /// Seek directly to a covered block. Failed writes can leave allocated
    /// pages empty, and a sparse torrent can skip entire pages.
    pub(super) fn next_block(&self, from: u64) -> Option<u64> {
        let (first, index, bit) = position(from);
        for (&page, words) in self.pages.range(first..) {
            let start = if page == first { index } else { 0 };
            for (slot, &word) in words.iter().enumerate().skip(start) {
                let eligible = if (page, slot) == (first, index) {
                    word & !(bit - 1)
                } else {
                    word
                };
                if eligible != 0 {
                    let word = page.checked_mul(WORDS as u64)?.checked_add(slot as u64)?;
                    return word
                        .checked_mul(BITS)?
                        .checked_add(eligible.trailing_zeros().into());
                }
            }
        }
        None
    }

    pub(super) fn begin(&mut self, offset: u64) -> Pending<'_> {
        let (page, index, bit) = position(offset / BLOCK);
        let words = self
            .pages
            .entry(page)
            .or_insert_with(|| Box::new([0; WORDS]));
        let word = &mut words[index];
        *word &= !bit;
        Pending { word, bit }
    }

    pub(super) fn includes(&self, bytes: Range<u64>) -> bool {
        (bytes.start / BLOCK..bytes.end.div_ceil(BLOCK)).all(|block| {
            let (page, index, bit) = position(block);
            self.pages
                .get(&page)
                .is_some_and(|words| words[index] & bit != 0)
        })
    }
}

/// Dropping this guard on any error leaves the entire block unreadable.
#[must_use]
pub(super) struct Pending<'a> {
    word: &'a mut u64,
    bit: u64,
}

impl Pending<'_> {
    pub(super) fn complete(self) {
        *self.word |= self.bit;
    }
}
