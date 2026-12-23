//! Derive every byte from the fixture specification. Reading the seeder's
//! files would let the same path or indexing mistake pass on both sides.

use ito_domain::{FileId, FileManifest, LayoutEntry};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

pub(super) const PIECE: usize = 16 * 1024;
const A: usize = 4001;
const B: usize = 32 * PIECE + 2311;
const C: usize = PIECE + 859;

#[derive(Clone, Copy)]
pub(super) enum Format {
    V1,
    V2,
    Hybrid,
}

impl Format {
    pub(super) fn argument(self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
            Self::Hybrid => "hybrid",
        }
    }

    pub(super) fn check_topics(self, magnet: &str) {
        let mut topics = magnet.strip_prefix("magnet:?").expect("magnet").split('&');
        let mut topic = |prefix: &str, width| {
            let hash = topics
                .next()
                .and_then(|s| s.strip_prefix(prefix))
                .expect("exact topic");
            assert_eq!(hash.len(), width);
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        };
        if matches!(self, Self::V1 | Self::Hybrid) {
            topic("xt=urn:btih:", 40);
        }
        if matches!(self, Self::V2 | Self::Hybrid) {
            topic("xt=urn:btmh:1220", 64);
        }
        assert_eq!(topics.next(), None);
    }

    pub(super) fn check_manifest(self, manifest: &FileManifest) -> FileId {
        let file = |slot| FileId::new(slot).expect("one-based slot");
        let payload = |slot, bytes: usize| LayoutEntry::Payload {
            file_id: file(slot),
            bytes: bytes as u64,
        };
        let pad = |bytes| LayoutEntry::Padding {
            bytes: (PIECE - bytes % PIECE) as u64,
        };
        assert_eq!(manifest.piece_length(), PIECE as u64);
        match self {
            Self::V1 => {
                assert_eq!(
                    manifest.entries(),
                    [payload(1, A), payload(2, B), payload(3, C)]
                );
                file(2)
            }
            Self::V2 | Self::Hybrid => {
                assert_eq!(
                    manifest.entries(),
                    [
                        payload(1, A),
                        pad(A),
                        payload(3, B),
                        pad(B),
                        payload(5, C),
                        pad(C)
                    ]
                );
                file(3)
            }
        }
    }

    pub(super) fn selected_pieces(self) -> Range<u32> {
        match self {
            Self::V1 => 0..33,
            Self::V2 | Self::Hybrid => 1..34,
        }
    }

    pub(super) fn check_download(self, directory: &Path) {
        let files = payloads(directory, 1);
        check_bytes(&files[0], &middle_bytes());
        let mut edge = Vec::new();
        if matches!(self, Self::V1) {
            edge = pattern(0, A);
            edge.resize(A + B, 0);
            edge.extend(pattern(2, 33 * PIECE - A - B));
        }
        check_bytes(&directory.join("edge"), &edge);
    }

    pub(super) fn check_partial(self, directory: &Path, index: u32) {
        self.check_partial_group(directory, index..index + 1);
    }

    pub(super) fn check_partial_group(self, directory: &Path, pieces: Range<u32>) {
        let start = match self {
            Self::V1 => A,
            Self::V2 | Self::Hybrid => PIECE,
        };
        let offset = pieces.start as usize * PIECE - start;
        let mut expected = pattern(1, pieces.end as usize * PIECE - start);
        expected[..offset].fill(0);
        let paths = payloads(directory, 1);
        check_bytes(&directory.join("edge"), &[]);
        check_bytes(&paths[0], &expected);
    }

    pub(super) fn check_extended_download(self, directory: &Path) {
        let mut files = payloads(directory, 2);
        files.sort_by_key(|path| fs::metadata(path).expect("payload").len());
        check_bytes(&files[0], &pattern(2, C));
        check_bytes(&files[1], &pattern(1, B));
        let edge = match self {
            Self::V1 => pattern(0, A),
            Self::V2 | Self::Hybrid => Vec::new(),
        };
        check_bytes(&directory.join("edge"), &edge);
    }
}

pub(super) fn middle_bytes() -> Vec<u8> {
    pattern(1, B)
}

fn pattern(index: usize, size: usize) -> Vec<u8> {
    (0..size)
        .map(|offset| {
            let sample = 37 * index + offset + 17 * (offset / 127) + 53 * (offset / PIECE);
            1 + (sample % 127) as u8
        })
        .collect()
}

fn check_bytes(path: &Path, expected: &[u8]) {
    let bytes = fs::read(path).expect("managed file");
    assert_eq!(bytes.len(), expected.len());
    assert_eq!(
        bytes.iter().zip(expected).position(|(a, b)| a != b),
        None,
        "first mismatched byte"
    );
}

pub(super) fn payloads(directory: &Path, count: usize) -> Vec<PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(directory)
        .expect("private directory")
        .map(|entry| entry.expect("managed member").path())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 2 + count);
    assert_eq!(entries[0], directory.join("checkpoint"));
    assert_eq!(entries[1], directory.join("edge"));
    check_bytes(&entries[0], &[]);
    let files = entries.split_off(2);
    for file in &files {
        assert!(
            file.file_name()
                .expect("member")
                .to_string_lossy()
                .starts_with("payload-")
        );
    }
    files
}

pub(super) fn check_empty(directory: &Path, count: usize) {
    check_bytes(&directory.join("edge"), &[]);
    for path in payloads(directory, count) {
        check_bytes(&path, &[]);
    }
}

pub(super) fn check_complete_files(directory: &Path) -> u64 {
    let mut files = payloads(directory, 3);
    files.sort_by_key(|path| fs::metadata(path).expect("payload").len());
    check_bytes(&files[0], &pattern(0, A));
    check_bytes(&files[1], &pattern(2, C));
    check_bytes(&files[2], &middle_bytes());
    check_bytes(&directory.join("edge"), &[]);
    (A + B + C) as u64
}

pub(super) fn check_interior_piece(directory: &Path) {
    // The independent v1 receiver requests only index 4. Ignore allocation
    // beyond this range and verify exactly what the sender authorized.
    let offset = 4 * PIECE - A;
    let payload = fs::read(directory.join("incoming/ito/b.bin")).expect("interior payload");
    let range = offset..offset + PIECE;
    assert_eq!(&payload[range.clone()], &middle_bytes()[range]);
}

pub(super) fn check_receiver(directory: &Path) {
    let root = directory.join("incoming/ito");
    for (index, (name, length)) in [("a.bin", A), ("b.bin", B), ("c.bin", C)]
        .into_iter()
        .enumerate()
    {
        check_bytes(&root.join(name), &pattern(index, length));
    }
}
