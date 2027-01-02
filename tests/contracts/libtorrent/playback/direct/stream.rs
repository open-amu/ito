//! A seek across two large pieces can complete only after verifying
//! the unrequested end, including a neighbor in the boundary file.

use super::*;
use ito_ports::{
    playback::{PieceRead, PieceVerifier},
    sources::MetainfoBytes,
};

const PIECE: usize = 8 << 20;
const HASH: &[u8; 20] = b"m\xba\xcd\x8d\xcf3\xc1\xe6\xd0=&\x88\xff5\xa9};E\x98o";

fn metadata() -> Vec<u8> {
    // Two 8 MiB pieces of 'x', with all but three bytes of the second
    // piece assigned to an unselected file.
    let mut bytes = b"d4:infod5:filesld6:lengthi8388611e4:pathl1:aeed6:lengthi8388605e4:pathl1:beee4:name1:x12:piece lengthi8388608e6:pieces40:".to_vec();
    bytes.extend(HASH);
    bytes.extend(HASH);
    bytes.extend(b"ee");
    bytes
}

#[test]
fn a_late_bad_boundary_byte_prevents_delivery_of_the_good_prefix_of_a_large_piece() {
    exercise(
        metadata(),
        &[file(1)],
        [vec![b'x'; PIECE], vec![b'x'; PIECE]],
        Damage {
            member: None,
            byte: 2 * PIECE - 1,
            piece: 1,
            reader: file(1),
            offset: PIECE as i64 - 1,
            expected: b"xx",
        },
    );
}

// Alter a later pinned read after the genuine verifier authenticates the
// whole piece. No second file handle is required on an exclusive volume.
struct Changed {
    proofs: PieceHashes,
    scans: usize,
    copies: usize,
}

impl PieceVerifier for Changed {
    fn from_metainfo(bytes: &MetainfoBytes, layout: &FileManifest) -> Result<Self, StoreFailure> {
        Ok(Self {
            proofs: PieceHashes::from_metainfo(bytes, layout)?,
            scans: 0,
            copies: 0,
        })
    }

    fn verify(&self, piece: u32, bytes: &[u8]) -> Result<(), StoreFailure> {
        self.proofs.verify(piece, bytes)
    }

    fn scan(&mut self, piece: u32, read: &mut PieceRead<'_>) -> Result<(), StoreFailure> {
        self.scans += 1;
        self.proofs.scan(piece, read)
    }

    fn copy(
        &mut self,
        piece: u32,
        offset: u32,
        output: &mut [u8],
        read: &mut PieceRead<'_>,
    ) -> Result<(), StoreFailure> {
        assert_eq!(self.scans, 1);
        self.copies += 1;
        self.proofs
            .copy(piece, offset, output, &mut |start, bytes| {
                read(start, bytes)?;
                if self.copies == 2 {
                    assert_eq!(bytes.len(), WIDTH);
                    bytes[WIDTH - 1] ^= 1;
                }
                Ok(())
            })
    }
}

#[test]
fn seeking_inside_a_verified_large_piece_rechecks_the_entire_touched_block() {
    let t = Trial::new(metadata(), 64);
    t.confirm(&[file(1)]);
    for piece in 0..2 {
        repair::write(&t, piece, &vec![b'x'; PIECE]);
    }
    repair::retire(&t);
    let task = t.snapshot();
    let files = t.host.files(&t.root);
    let mut playback = files
        .playback(
            t.client.scope,
            task.execution().task,
            task.direct_playback().expect("completed"),
            PlaybackInput::<Libtorrent<WriteHandle>>::direct::<Changed>(),
        )
        .expect("group");
    let reader = playback.open(file(1)).expect("reader");
    let first = playback.seek(reader, 0, 2, deadline()).expect("first");
    assert_eq!(playback.poll(first), Ok(RangeStatus::Ready(b"xx")));
    let next = playback.seek(reader, 3, 2, deadline()).expect("seek");
    let damage = StoreFailure::PieceRecheckRequired { piece_index: 0 };
    assert_eq!(playback.poll(next), Err(damage.into()));
    assert_eq!(playback.poll(first), Err(StoreFailure::StalePlan.into()));
    assert_eq!(
        t.snapshot(),
        task.invalidate_completion().expect("withdraw")
    );
    playback.close().expect("close");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}
