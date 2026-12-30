//! Piece layers lie outside the info dictionary. Their lengths and the
//! stored envelope digest cannot authenticate the pieces they describe.

use super::*;
use ito_libtorrent::sources::PieceHashes;
use ito_ports::{
    playback::PieceVerifier,
    sources::MetainfoBytes,
    store::StoreFailure::{Corrupt, OutOfRange, PieceRecheckRequired},
};

const PIECE: usize = 65536;

fn layout(meta: &Metainfo) -> FileManifest {
    meta.layout(ManifestId::new(9).expect("manifest"))
        .expect("native slots")
}

fn proofs(bytes: &[u8]) -> (PieceHashes, FileManifest) {
    let (meta, _) = Metainfo::extract(bytes).expect("metainfo");
    let files = layout(&meta);
    let hashes = PieceHashes::from_metainfo(meta.metainfo_bytes(), &files).expect("proofs");
    (hashes, files)
}

fn shared_layer() -> Vec<u8> {
    // Two identical files of two full pieces of 'q', then "xyz". Each
    // final piece needs three empty leaves. The layer needs one empty piece.
    const ROOT: &[u8; 32] = b"\xb3\x95\xbc\xc1\x23\xa1\x83\x78\x7f\x6c\xf3\xaf\xce\xd8\x21\x9e\
                               \xaa\xc8\x7a\x9d\xbd\xac\xd5\xdf\xc3\x3f\x50\x3e\xf8\x5b\xdb\xe3";
    const FULL: &[u8; 32] = b"\x6c\xd2\xd8\x62\x39\x50\x28\x88\x9d\x2f\xe5\xd8\x2f\x8b\x51\xb6\
                               \x57\x62\x46\x11\x5e\x6a\x00\x21\x1e\x3c\xb4\xae\x60\xc5\xe7\x58";
    const LAST: &[u8; 32] = b"\xf8\xf5\x99\xea\x88\xfa\x16\x3e\x44\x6c\xf3\x90\x40\x34\x9e\x5b\
                               \x9a\xbf\x94\x9f\x90\x2e\x1e\x17\xa4\xd0\x7b\x52\xdb\x06\xd5\x0c";
    let mut bytes = b"d4:infod9:file treed".to_vec();
    for name in ["a", "b"] {
        bytes.extend(format!("1:{name}d0:d6:lengthi131075e11:pieces root32:").bytes());
        bytes.extend(ROOT);
        bytes.extend(b"ee");
    }
    bytes.extend(
        format!("e12:meta versioni2e4:name1:x12:piece lengthi{PIECE}ee12:piece layersd32:").bytes(),
    );
    bytes.extend(ROOT);
    bytes.extend(b"96:");
    bytes.extend(FULL);
    bytes.extend(FULL);
    bytes.extend(LAST);
    bytes.extend(b"ee");
    bytes
}

#[test]
fn a_same_length_piece_layer_under_the_right_key_cannot_forge_offline_verification() {
    let mut bytes = shared_layer();
    let (valid, _) = Metainfo::extract(&bytes).expect("shared v2 layer");
    assert!(valid.has_required_piece_layers());
    let tail = bytes.len() - 3;
    bytes[tail] ^= 1;
    let (forged, _) = Metainfo::extract(&bytes).expect("unchanged info");
    assert_eq!(
        forged.metainfo_bytes().content_id(),
        valid.metainfo_bytes().content_id()
    );
    assert!(!forged.has_required_piece_layers());
    let files = layout(&valid);
    assert_eq!(
        PieceHashes::from_metainfo(forged.metainfo_bytes(), &files).err(),
        Some(Corrupt)
    );
    let field = b"12:piece layers";
    bytes.truncate(
        bytes
            .windows(field.len())
            .position(|word| word == field)
            .expect("layers"),
    );
    bytes.push(b'e');
    let (missing, _) = Metainfo::extract(&bytes).expect("absent layer");
    assert_eq!(
        PieceHashes::from_metainfo(missing.metainfo_bytes(), &files).err(),
        Some(Corrupt)
    );
}

#[test]
fn a_shared_v2_layer_keeps_both_files_short_tails_at_the_full_tree_width() {
    let (hashes, files) = proofs(&shared_layer());
    assert_eq!(files.piece_count(), 6);
    let full = vec![b'q'; PIECE];
    for index in [0, 1, 3, 4] {
        assert_eq!(hashes.verify(index, &full), Ok(()));
    }
    for index in [2, 5] {
        let offset = u64::from(index) * PIECE as u64;
        let size = (files.total_bytes() - offset).min(PIECE as u64) as usize;
        let mut last = vec![0; size];
        last[..3].copy_from_slice(b"xyz");
        assert_eq!(hashes.verify(index, &last), Ok(()));
        last[2] ^= 1;
        assert_eq!(
            hashes.verify(index, &last),
            Err(PieceRecheckRequired { piece_index: index })
        );
    }
}

#[test]
fn a_single_v2_piece_without_layers_rounds_only_its_own_leaf_count() {
    // A 128 KiB piece would normally have eight leaves. Three data leaves
    // of lengths 16384, 16384 and 3 need just one zero leaf here.
    let mut meta = b"d4:infod9:file treed1:yd0:d6:lengthi32771e11:pieces root32:".to_vec();
    meta.extend(
        b"\x26\x1b\x0f\x9c\x51\xea\xff\x85\xb2\x0a\x55\xaf\xd2\xf7\xe3\xce\
                  \xa1\xf1\xcf\x86\x61\x72\x64\xff\x3c\x0b\xa7\x3e\xcd\x0f\x1d\x48",
    );
    meta.extend(b"eee12:meta versioni2e4:name1:x12:piece lengthi131072eee");
    let (hashes, files) = proofs(&meta);
    assert_eq!(files.piece_count(), 1);
    let mut data = vec![b'q'; 32768];
    data.extend(b"xyz");
    data.resize(files.total_bytes() as usize, 0);
    assert_eq!(hashes.verify(0, &data), Ok(()));
    data[32770] ^= 1;
    assert_eq!(
        hashes.verify(0, &data),
        Err(PieceRecheckRequired { piece_index: 0 })
    );
}

#[test]
fn a_hybrid_checks_both_digests_and_v2_rejects_nonzero_alignment_bytes() {
    let valid = formats::metadata(formats::Format::Hybrid);
    let piece = formats::first_piece();
    let (hybrid, _) = proofs(&valid);
    assert_eq!(hybrid.verify(0, &piece), Ok(()));
    let damaged = Err(PieceRecheckRequired { piece_index: 0 });
    for field in [b"11:pieces root32:".as_slice(), b"6:pieces40:"] {
        let mut other = valid.clone();
        let start = valid
            .windows(field.len())
            .position(|word| word == field)
            .expect("digest");
        other[start + field.len()] ^= 1;
        let (only_one_matches, _) = proofs(&other);
        assert_eq!(only_one_matches.verify(0, &piece), damaged);
    }
    let (v2, _) = proofs(&formats::metadata(formats::Format::V2));
    assert_eq!(v2.verify(0, &piece), Ok(()));
    let mut second = vec![b'B'; 32768];
    assert_eq!(v2.verify(1, &second), Ok(()));
    assert_eq!(hybrid.verify(1, &second), Ok(()));
    second[16384] ^= 1;
    assert_eq!(
        hybrid.verify(1, &second),
        Err(PieceRecheckRequired { piece_index: 1 })
    );
    let mut pad = piece;
    pad[16387] = 1;
    assert_eq!(v2.verify(0, &pad), damaged);
    assert_eq!(hybrid.verify(0, &pad), damaged);
}

#[test]
fn a_v1_piece_includes_both_unselected_neighbors_and_the_exact_last_length() {
    let (hashes, _) = proofs(&pieces::metadata());
    let mut first = pieces::first();
    assert_eq!(hashes.verify(0, &first), Ok(()));
    first[0] ^= 1;
    assert_eq!(
        hashes.verify(0, &first),
        Err(PieceRecheckRequired { piece_index: 0 })
    );
    assert_eq!(hashes.verify(1, b"aaatail"), Ok(()));
    assert_eq!(
        hashes.verify(1, b"aaataiX"),
        Err(PieceRecheckRequired { piece_index: 1 })
    );
    for invalid in [&b""[..], b"aaatai", b"aaatailx"] {
        assert_eq!(hashes.verify(1, invalid), Err(OutOfRange));
    }
    assert_eq!(hashes.verify(2, &[]), Err(OutOfRange));
    assert_eq!(hashes.verify(u32::MAX, &[1]), Err(OutOfRange));
}

#[test]
fn the_stored_identity_and_native_layout_must_both_match_before_reading() {
    let (meta, _) = Metainfo::extract(&pieces::metadata()).expect("v1");
    let expected = layout(&meta);
    let other = MetainfoBytes::new(
        pieces::different_content(),
        meta.metainfo_bytes().content_id(),
    )
    .expect("same shape");
    assert_eq!(
        PieceHashes::from_metainfo(&other, &expected).err(),
        Some(Corrupt)
    );
    let mut entries = expected.entries();
    entries.swap(0, 2);
    let reordered = FileManifest::new(expected.manifest_id(), expected.piece_length(), &entries)
        .expect("different slots");
    assert_eq!(
        PieceHashes::from_metainfo(meta.metainfo_bytes(), &reordered).err(),
        Some(Corrupt)
    );
}
