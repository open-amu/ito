//! Arrival numbers tag the bytes even when the file has holes. Keep the
//! shuffled file and its helper on the same pinned scratch directory.

use super::{BLOCK, MIB, PAYLOAD, SECOND, SHARE, WINDOW, check};
use ito_winfs_sys::{handles, open};
use std::{ffi::OsStr, fs::File, io::Read, os::windows::fs::OpenOptionsExt};

const BLOCKS: u64 = (MIB / BLOCK) as u64;

/// The arm drops its parent handle after readback or on unwind. The owner
/// and helper each release their own file before readback.
pub(super) enum Pieces {
    Append,
    Scattered { parent: File, slots: Vec<u64> },
}

// The same permutation for every arm at a given cap. Keep this seed
// independent of the byte pattern and consume no randomness during timing.
fn shuffled(count: u64) -> Vec<u64> {
    let mut slots: Vec<_> = (0..count).collect();
    let mut seed = 0x67af_8213_u32;
    for i in (1..slots.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        slots.swap(i, seed as usize % (i + 1));
    }
    slots
}

fn position(slots: &[u64], block: u64) -> u64 {
    slots[(block / BLOCKS) as usize] * MIB as u64 + block % BLOCKS * BLOCK as u64
}

// Build the inverse by file position. The last arrival can end halfway
// through an interior piece, leaving a hole all the way to the next one.
fn prefixes(slots: &[u64], count: u64) -> Vec<(u64, usize)> {
    let mut spans = vec![(0, 0); slots.len()];
    for (index, &slot) in slots.iter().enumerate() {
        let first = index as u64 * BLOCKS;
        if first >= count {
            break;
        }
        let span = &mut spans[slot as usize];
        assert_eq!(span.1, 0, "reused piece");
        *span = (first, (count - first).min(BLOCKS) as usize * BLOCK);
    }
    let last = spans.iter().rposition(|&(_, n)| n != 0).expect("payload");
    spans.truncate(last + 1);
    spans
}

impl Pieces {
    pub(super) fn new(rate: u64, scattered: bool) -> Self {
        if !scattered {
            return Self::Append;
        }
        tests::verify();
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let parent = File::options()
            .read(true)
            .share_mode(SHARE)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(".")
            .expect("pin scratch directory");
        let slots = shuffled(rate * (WINDOW / SECOND));
        Self::Scattered { parent, slots }
    }

    pub(super) fn create(&self) -> File {
        match self {
            Self::Append => File::options()
                .read(true)
                .write(true)
                .share_mode(SHARE)
                .create_new(true)
                .open(PAYLOAD),
            Self::Scattered { parent, .. } => {
                open::create_sparse_child(parent, OsStr::new(PAYLOAD))
            }
        }
        .expect("fresh file")
    }

    pub(super) fn reopen(&self, owner: &File) -> File {
        match self {
            Self::Append => File::options()
                .write(true)
                .share_mode(SHARE)
                .open(PAYLOAD)
                .expect("second open"),
            Self::Scattered { parent, .. } => {
                let other = open::child(parent, OsStr::new(PAYLOAD), open::Kind::Positioned)
                    .expect("second open");
                handles::check_kind(&other, false).expect("single link");
                assert_eq!(
                    handles::identity(owner).expect("owner identity"),
                    handles::identity(&other).expect("helper identity")
                );
                other
            }
        }
    }

    pub(super) fn offset(&self, block: u64) -> u64 {
        match self {
            Self::Append => block * BLOCK as u64,
            Self::Scattered { slots, .. } => position(slots, block),
        }
    }

    pub(super) fn verify(&self, count: u64, pattern: &[u8]) -> String {
        let mut reader = File::open(PAYLOAD).expect("readback");
        let mut buffer = vec![0; MIB];
        let receipt = match self {
            Self::Append => {
                for first in (0..count).step_by(MIB / BLOCK) {
                    let size = ((count - first) as usize * BLOCK).min(MIB);
                    reader
                        .read_exact(&mut buffer[..size])
                        .expect("short payload");
                    check(&buffer[..size], first, pattern);
                }
                String::new()
            }
            Self::Scattered { slots, .. } => {
                let spans = prefixes(slots, count);
                let mut eof = 0;
                for (i, &(first, size)) in spans.iter().enumerate() {
                    let end = if i + 1 == spans.len() { size } else { MIB };
                    reader
                        .read_exact(&mut buffer[..end])
                        .expect("short payload");
                    check(&buffer[..size], first, pattern);
                    assert!(buffer[size..end].iter().all(|&b| b == 0), "nonzero hole");
                    eof += end;
                }
                format!(r#","scattered_first_piece":{},"eof_bytes":{eof}"#, slots[0])
            }
        };
        assert_eq!(reader.read(&mut buffer[..1]).expect("end"), 0);
        receipt
    }
}

#[path = "pieces/tests.rs"]
mod tests;
