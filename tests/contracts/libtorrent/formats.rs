//! v2 hashes only the physical leaves while a hybrid's v1 hash covers
//! padding as well. Both formats must enforce the same selection barrier.

use super::*;
use ito_ports::files::FileStore;
use std::fs;

const BLOCK: usize = 16 * 1024;
const PIECE: usize = BLOCK * 2;

pub(super) enum Format {
    V2,
    Hybrid,
}

pub(super) fn first_piece() -> Vec<u8> {
    let mut data = vec![b'A'; BLOCK];
    data.extend_from_slice(b"xyz");
    data.resize(PIECE, 0);
    data
}

pub(super) fn metadata(format: Format) -> Vec<u8> {
    // Each file is one piece. Each root is SHA-256 over the two concatenated
    // leaf digests. File a's second leaf is exactly "xyz" without padding.
    const ROOT_A: &[u8; 32] = b"\x05\xf7\x3c\x4a\x09\xdc\xad\x76\x32\xf3\x47\x2f\x05\x86\x3f\x2a\
                            \x87\xd9\x36\x68\x75\x7a\xb4\x02\xa6\xcd\x6c\xb0\x2f\xf2\x1f\x7d";
    const ROOT_B: &[u8; 32] = b"\x30\x93\x7a\xc8\xe9\x04\x40\x5f\xfc\xf1\x16\xd6\x10\x99\x55\x64\
                            \xd4\xb1\x9e\xa5\x24\xdb\x9b\x6e\xad\x97\xf0\x1e\xb7\x57\x52\x61";
    // SHA-1 of the two full logical pieces: first_piece(), then 32 KiB of B.
    const V1: &[u8; 40] = b"\x33\x90\x4a\x06\xb1\xc1\x31\x78\x15\x7c\x40\xe4\x19\xc3\xf4\x5d\x44\xc7\x2e\xb2\
                        \x04\xc0\xcf\xf9\x99\x69\x8c\x85\x34\x26\x89\xee\x02\x34\x30\xa8\xd3\x95\x6a\xfb";
    let mut bytes = b"d4:infod9:file treed1:ad0:d6:lengthi16387e11:pieces root32:".to_vec();
    bytes.extend_from_slice(ROOT_A);
    bytes.extend_from_slice(b"ee1:bd0:d6:lengthi32768e11:pieces root32:");
    bytes.extend_from_slice(ROOT_B);
    bytes.extend_from_slice(b"eee");
    if matches!(format, Format::Hybrid) {
        bytes.extend_from_slice(b"5:filesld6:lengthi16387e4:pathl1:aee");
        bytes.extend_from_slice(b"d4:attr1:p6:lengthi16381e4:pathl4:.pad5:16381ee");
        bytes.extend_from_slice(b"d6:lengthi32768e4:pathl1:beee");
    }
    bytes.extend_from_slice(b"12:meta versioni2e4:name1:x12:piece lengthi32768e");
    if matches!(format, Format::Hybrid) {
        bytes.extend_from_slice(b"6:pieces40:");
        bytes.extend_from_slice(V1);
    }
    bytes.extend_from_slice(b"e12:piece layersdee");
    bytes
}

pub(super) fn trial(format: Format) -> Trial {
    let trial = Trial::new(metadata(format), 64);
    assert_eq!(trial.manifest.piece_count(), 2);
    assert_eq!(trial.manifest.piece_length(), PIECE as u64);
    assert_eq!(
        trial.manifest.entries(),
        [
            LayoutEntry::Payload {
                file_id: file(1),
                bytes: 16_387
            },
            LayoutEntry::Padding { bytes: 16_381 },
            LayoutEntry::Payload {
                file_id: file(3),
                bytes: 32_768
            },
        ]
    );
    trial
}

fn check_files(trial: &Trial, payload: &[u8]) {
    let task = trial.binding.attempt.execution.task;
    let base = trial
        .host
        .store
        .manifest(trial.host.history, task)
        .expect("base");
    let dir = trial.dir.path().join(base.name());
    let mut files = fs::read_dir(&dir)
        .expect("private directory")
        .map(|entry| entry.expect("member").path())
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0], dir.join("checkpoint"));
    assert_eq!(files[1], dir.join("edge"));
    assert!(
        files[2]
            .file_name()
            .expect("filename")
            .to_string_lossy()
            .starts_with("payload-")
    );
    for file in &files[..2] {
        assert_eq!(fs::metadata(file).expect("auxiliary").len(), 0);
    }
    assert_eq!(fs::read(&files[2]).expect("selected payload"), payload);
}

#[test]
fn a_v2_piece_with_a_bad_second_leaf_can_be_retried_without_accepting_the_first_submission() {
    let trial = trial(Format::V2);
    let task = trial.confirm(&[file(1)]);
    let mut damaged = first_piece();
    damaged[BLOCK + 1] ^= 1;
    trial
        .driver
        .submit_piece(&task, 0, damaged.clone())
        .expect("submit two leaves");
    let rejected = trial.settle();
    assert_eq!(rejected.piece, PieceState::Rejected);
    assert_eq!(rejected.network_bytes, 0);
    assert!(!trial.driver.have(trial.binding, 0).expect("rejected"));
    check_files(&trial, &damaged[..BLOCK + 3]);
    trial
        .driver
        .submit_piece(&task, 0, first_piece())
        .expect("replace bad data");
    let accepted = trial.settle();
    assert_eq!(accepted.piece, PieceState::Idle);
    assert_eq!(accepted.network_bytes, 0);
    assert!(trial.driver.have(trial.binding, 0).expect("rehashed"));
    assert!(!trial.driver.have(trial.binding, 1).expect("unselected"));
    check_files(&trial, &first_piece()[..BLOCK + 3]);
    trial.driver.close().expect("join");
}

#[test]
fn a_hybrid_requires_exact_zero_padding_and_rejects_a_wholly_unselected_piece() {
    let trial = trial(Format::Hybrid);
    let task = trial.confirm(&[file(1)]);
    let mut nonzero = first_piece();
    nonzero[BLOCK + 3] = 1;
    assert_eq!(
        trial.driver.submit_piece(&task, 0, nonzero),
        Err(DriverError::Invalid)
    );
    assert_eq!(
        trial
            .driver
            .submit_piece(&task, 0, first_piece()[..BLOCK + 3].to_vec()),
        Err(DriverError::Invalid)
    );
    assert_eq!(
        trial.driver.submit_piece(&task, 1, vec![b'B'; PIECE]),
        Err(DriverError::Invalid)
    );
    assert!(!trial.driver.have(trial.binding, 0).expect("not ingested"));
    check_files(&trial, &[]);
    trial
        .driver
        .submit_piece(&task, 0, first_piece())
        .expect("both hash families");
    let accepted = trial.settle();
    assert_eq!(accepted.piece, PieceState::Idle);
    assert_eq!(accepted.network_bytes, 0);
    assert!(trial.driver.have(trial.binding, 0).expect("verified"));
    assert!(!trial.driver.have(trial.binding, 1).expect("not selected"));
    check_files(&trial, &first_piece()[..BLOCK + 3]);
    trial.driver.close().expect("join");
}
