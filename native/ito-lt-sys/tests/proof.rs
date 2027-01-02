//! A parked reader can keep one proof, but must check complete overlapping
//! blocks on every delivery. A failed callback never publishes a prefix.
#![cfg(feature = "native")]

use ito_lt_sys::{BlockProof, NativeError, V2Piece};

const PIECE: usize = 8 << 20;
const BLOCK: usize = 1 << 14;
// Eight MiB of 'x'. The root is nine levels above the repeated leaf.
const V1: [u8; 20] = *b"m\xba\xcd\x8d\xcf3\xc1\xe6\xd0=&\x88\xff5\xa9};E\x98o";
const V2: V2Piece = V2Piece {
    root: *b"v\xae\xf6?\xa2+\xbc\x95@\xa8B%\xd2G\xaf\xa9\xe4\x0bS\xffd\x95\x9c\x96\x83@\x93^\xcd\xa2\xe3\xf4",
    payload: PIECE as u32,
    width: PIECE as u32,
};

fn fill(_: u32, bytes: &mut [u8]) -> bool {
    bytes.fill(b'x');
    true
}

#[test]
fn every_format_scans_in_chunks_and_a_change_outside_the_cut_invalidates_the_proof() {
    for (v1, v2) in [(Some(V1), None), (None, Some(V2)), (Some(V1), Some(V2))] {
        let mut consumed = 0;
        let mut proof = BlockProof::scan(PIECE, v1, v2, |offset, buffer| {
            assert_eq!(offset as usize, consumed);
            assert!((1..=1 << 20).contains(&buffer.len()));
            consumed += buffer.len();
            fill(offset, buffer)
        })
        .expect("whole piece");
        assert_eq!(consumed, PIECE);
        let mut output = [0; 2];
        proof
            .copy((BLOCK - 1) as u32, &mut output, |offset, buffer| {
                assert_eq!(offset, 0);
                assert_eq!(buffer.len(), 2 * BLOCK);
                fill(offset, buffer)
            })
            .expect("both complete blocks");
        assert_eq!(&output, b"xx");
        output.fill(7);
        assert_eq!(
            proof.copy((BLOCK - 1) as u32, &mut output, |_, buffer| {
                buffer.fill(b'x');
                buffer[2 * BLOCK - 1] = b'y';
                true
            }),
            Err(NativeError::PieceRecheckRequired)
        );
        assert_eq!(output, [7; 2]);
        assert_eq!(proof.copy(0, &mut output, fill), Err(NativeError::Stale));
    }
}

#[test]
fn a_stream_error_or_panic_is_not_content_damage_and_never_leaves_a_reusable_proof() {
    let mut calls = 0;
    let cancelled = BlockProof::scan(PIECE, Some(V1), None, |offset, block| {
        calls += 1;
        offset == 0 && fill(offset, block)
    });
    assert_eq!(cancelled.err(), Some(NativeError::Failed));
    assert_eq!(calls, 2);
    let mut proof = BlockProof::scan(PIECE, Some(V1), None, fill).expect("proof");
    let mut output = vec![2; PIECE];
    assert_eq!(
        proof.copy(0, &mut output, |offset, buf| offset == 0
            && fill(offset, buf)),
        Err(NativeError::Failed)
    );
    assert!(output.iter().all(|&byte| byte == 2));
    assert_eq!(proof.copy(0, &mut output, fill), Err(NativeError::Stale));
    let unwound = BlockProof::scan(PIECE, Some(V1), None, |_, _| panic!("reader"));
    assert_eq!(unwound.err(), Some(NativeError::Failed));
}

#[test]
fn hybrid_rejects_either_wrong_hash_and_nonzero_padding_at_the_short_leaf() {
    let payload = (4 << 20) + 3;
    let v1 = *b"\xd4\x17x\xe9\x98\x93yj\x9c\xa4\x03\x8e\xe1\x0e\xb0$\xfe\xca\xea\x89";
    let v2 = V2Piece {
        root: *b"M\\\xbe~4-\x9bIM\x9e\xb3)]\xc1\x91\x85@\xa5\xca\r\xee\x1eh\x80\xcb\x08tj}l\xa2m",
        payload,
        ..V2
    };
    let padded = |at: u32, block: &mut [u8]| {
        block.fill(0);
        let used = (payload.saturating_sub(at) as usize).min(block.len());
        block[..used].fill(b'x');
        true
    };
    let mut proof = BlockProof::scan(PIECE, Some(v1), Some(v2), padded).expect("padded proof");
    let mut edge = [7; 3];
    proof.copy(payload - 1, &mut edge, padded).expect("padding");
    assert_eq!(&edge, b"x\0\0");
    let bad = Err(NativeError::PieceRecheckRequired);
    assert_eq!(proof.copy(payload - 1, &mut edge, fill), bad);
    assert_eq!(&edge, b"x\0\0");
    for (first, second) in [
        (V1, v2),
        (
            v1,
            V2Piece {
                root: V2.root,
                ..v2
            },
        ),
    ] {
        assert_eq!(
            BlockProof::scan(PIECE, Some(first), Some(second), padded).err(),
            Some(NativeError::PieceRecheckRequired)
        );
    }
}

#[test]
fn invalid_sizes_never_call_the_host_or_change_the_output() {
    let mut calls = 0;
    let mut read = |_: u32, _: &mut [u8]| {
        calls += 1;
        false
    };
    for n in [0, 536_854_529, usize::MAX] {
        assert_eq!(
            BlockProof::scan(n, Some(V1), None, &mut read).err(),
            Some(NativeError::Invalid)
        );
    }
    let mut proof = BlockProof::scan(PIECE, Some(V1), None, fill).expect("proof");
    let mut output = [9; 2];
    for offset in [PIECE as u32 - 1, u32::MAX] {
        assert_eq!(
            proof.copy(offset, &mut output, &mut read),
            Err(NativeError::Invalid)
        );
    }
    assert_eq!(output, [9; 2]);
    assert_eq!(calls, 0);
}
