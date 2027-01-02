//! The trusted table binds the proof to one piece. A changed block and
//! a lost read lease have distinct outcomes and both force a new scan.

use super::*;
use ito_domain::ManifestId;
use ito_ports::store::StoreFailure::{Busy, PieceRecheckRequired, StalePlan};

const WIDTH: usize = (4 << 20) + 3;

fn proofs() -> PieceHashes {
    let mut data = format!(
        "d4:infod6:lengthi{}e4:name1:x12:piece lengthi{WIDTH}e6:pieces40:",
        WIDTH * 2
    )
    .into_bytes();
    for _ in 0..2 {
        // SHA-1 of WIDTH bytes of 'x'.
        data.extend(b"\x07\xe4\x98C\xae\x99E[\x8c\xaf(\xb46\xc0\x1buTb\xd7\x06");
    }
    data.extend(b"ee");
    let (meta, _) = crate::sources::Metainfo::extract(&data).expect("v1 metadata");
    let layout = meta.layout(ManifestId::new(1).expect("id")).expect("files");
    PieceHashes::from_metainfo(meta.metainfo_bytes(), &layout).expect("digests")
}

fn read(_: u32, bytes: &mut [u8]) -> Result<(), StoreFailure> {
    bytes.fill(b'x');
    Ok(())
}

#[test]
fn a_piece_with_the_same_digest_cannot_reuse_the_previous_proof() {
    let mut hashes = proofs();
    let mut output = [9; 2];
    hashes.scan(0, &mut read).expect("first");
    assert_eq!(hashes.copy(1, 0, &mut output, &mut read), Err(StalePlan));
    hashes.scan(1, &mut read).expect("second");
    hashes
        .copy(1, WIDTH as u32 - 2, &mut output, &mut read)
        .expect("odd tail");
    assert_eq!(&output, b"xx");
    assert_eq!(hashes.copy(0, 0, &mut output, &mut read), Err(StalePlan));
}

#[test]
fn a_late_block_change_or_a_busy_pin_discards_all_digests_before_reuse() {
    let mut hashes = proofs();
    let mut output = [9; 2];
    hashes.scan(0, &mut read).expect("first");
    let damaged = hashes.copy(0, 0, &mut output, &mut |_, bytes| {
        bytes.fill(b'x');
        bytes[5] = b'y';
        Ok(())
    });
    assert_eq!(damaged, Err(PieceRecheckRequired { piece_index: 0 }));
    assert_eq!(output, [9; 2]);
    assert_eq!(hashes.copy(0, 0, &mut output, &mut read), Err(StalePlan));
    hashes.scan(0, &mut read).expect("fresh pass");
    assert_eq!(
        hashes.copy(0, 0, &mut output, &mut |_, _| Err(Busy)),
        Err(Busy)
    );
    assert_eq!(hashes.copy(0, 0, &mut output, &mut read), Err(StalePlan));
    hashes.scan(0, &mut read).expect("fresh pass");
    assert_eq!(hashes.scan(1, &mut |_, _| Err(Busy)), Err(Busy));
    assert_eq!(hashes.copy(0, 0, &mut output, &mut read), Err(StalePlan));
    assert_eq!(output, [9; 2]);
}
