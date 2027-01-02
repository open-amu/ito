//! Sequential writes need only two run boundaries. Fragmented writes
//! switch to one bit per block before run storage outgrows a bitmap.

use std::ops::Range;

pub(super) enum Partial {
    /// Alternating inclusive start and exclusive end of each covered run.
    Runs(Vec<u16>),
    Bits {
        words: Box<[u64]>,
        covered: u16,
    },
}

const BITS: usize = u64::BITS as usize;

impl Partial {
    pub(super) fn new(full: bool, limit: u16) -> Self {
        Self::Runs(if full { vec![0, limit] } else { Vec::new() })
    }

    pub(super) fn includes(&self, mut blocks: Range<u16>) -> bool {
        match self {
            Self::Runs(edges) => {
                let next = edges.partition_point(|&edge| edge <= blocks.start);
                next % 2 == 1 && blocks.end <= edges[next]
            }
            Self::Bits { words, .. } => blocks.all(|block| {
                let block = usize::from(block);
                words[block / BITS] & (1 << (block % BITS)) != 0
            }),
        }
    }

    /// Return the exact population, including after an overlapping grant
    /// or a second revocation of a block straddling two files.
    pub(super) fn update(&mut self, blocks: Range<u16>, grant: bool, limit: u16) -> u16 {
        match self {
            Self::Runs(edges) => {
                // Replace every transition in the closed interval. Keep a
                // transition at either end only if that neighbor differs.
                let first = edges.partition_point(|&edge| edge < blocks.start);
                let last = edges.partition_point(|&edge| edge <= blocks.end);
                let start = ((first % 2 == 1) != grant).then_some(blocks.start);
                let end = ((last % 2 == 1) != grant).then_some(blocks.end);
                edges.splice(first..last, start.into_iter().chain(end));
                let runs = edges
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[start, end]| start..end);
                let covered = runs.clone().map(|run| run.end - run.start).sum();
                let size = usize::from(limit).div_ceil(BITS);
                if edges.len() * size_of::<u16>() >= size * size_of::<u64>() {
                    let mut words = vec![0; size].into_boxed_slice();
                    for block in runs.flatten().map(usize::from) {
                        words[block / BITS] |= 1 << (block % BITS);
                    }
                    *self = Self::Bits { words, covered };
                }
                covered
            }
            Self::Bits { words, covered } => {
                for block in blocks.map(usize::from) {
                    let word = &mut words[block / BITS];
                    let bit = 1 << (block % BITS);
                    if grant && *word & bit == 0 {
                        *word |= bit;
                        *covered += 1;
                    } else if !grant && *word & bit != 0 {
                        *word &= !bit;
                        *covered -= 1;
                    }
                }
                *covered
            }
        }
    }
}
