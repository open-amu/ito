//! Sparse files can return zeros from holes. Rehashing may touch only blocks
//! fully written or submitted from the pins by this writer. Coverage permits
//! a hash read and says nothing about the verdict.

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

    /// Revoke these blocks before the first byte of them changes. Even a
    /// failed write leaves their page allocated as evidence.
    pub(super) fn revoke(&mut self, blocks: Range<u64>) {
        for block in blocks {
            let (word, bit) = self.word(block);
            *word &= !bit;
        }
    }

    /// Only call once every byte of these blocks has been transferred.
    pub(super) fn grant(&mut self, blocks: Range<u64>) {
        for block in blocks {
            let (word, bit) = self.word(block);
            *word |= bit;
        }
    }

    fn word(&mut self, block: u64) -> (&mut u64, u64) {
        let (page, index, bit) = position(block);
        let words = self
            .pages
            .entry(page)
            .or_insert_with(|| Box::new([0; WORDS]));
        (&mut words[index], bit)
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
