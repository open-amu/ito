//! Compare the packed form with direct block flags through repeated
//! revocations, overlapping grants, fragmentation and a change of mapping.

use super::*;
use ito_domain::{FileId, LayoutEntry, ManifestId};

fn coverage(width: u64, bytes: u64) -> Coverage {
    let entry = LayoutEntry::Payload {
        file_id: FileId::new(1).expect("file"),
        bytes,
    };
    let layout = FileManifest::new(ManifestId::new(1).expect("manifest"), width, &[entry])
        .expect("valid layout");
    Coverage::new(&layout)
}

#[test]
fn a_maximum_layout_keeps_only_incomplete_pieces_in_block_storage() {
    let mut coverage = coverage(MAX_PIECE_LENGTH, MAX_PIECE_LENGTH * MAX_PIECES);
    assert_eq!(size_of_val(coverage.complete.as_ref()), 256 * 1024);
    assert!(coverage.partial.is_empty());
    let end = coverage.total;
    let last = end - MAX_PIECE_LENGTH;
    let index = (MAX_PIECES - 1) as u32;
    coverage.grant(last..last + BLOCK, true);
    coverage.grant(end - BLOCK..end, true);
    assert_eq!(coverage.partial.len(), 1);
    assert!(matches!(coverage.partial[&index], Partial::Runs(_)));
    assert!(!coverage.includes(last..end));
    coverage.grant(last + BLOCK..end - BLOCK, true);
    assert!(coverage.partial.is_empty());
    assert!(coverage.includes(last..end));
    coverage.revoke(last + BLOCK..end - BLOCK);
    assert!(!coverage.includes(last..end));
    assert!(coverage.includes(last..last + BLOCK));
    assert!(coverage.includes(end - BLOCK..end));
    coverage.revoke(last..end);
    assert!(coverage.has_data());
    assert_eq!(coverage.next_piece(0), None);
    assert!(coverage.partial.is_empty());
    coverage.reset();
    assert!(!coverage.has_data());
}

#[test]
fn scattered_fragments_switch_to_bits_then_collapse_after_the_last_missing_block() {
    let width = 130 * BLOCK + 1;
    let mut coverage = coverage(width, 2 * width + 1);
    for block in (0..131).step_by(2) {
        let start = width + block * BLOCK;
        let end = (start + BLOCK).min(2 * width);
        coverage.grant(start..end, true);
        coverage.grant(start..end, true);
    }
    assert!(matches!(coverage.partial[&1], Partial::Bits { .. }));
    for block in 0..131 {
        let start = width + block * BLOCK;
        assert_eq!(coverage.includes(start..start + 1), block % 2 == 0);
    }
    coverage.grant(2 * width..2 * width + 1, true);
    assert_eq!(coverage.next_piece(0), Some(1));
    assert_eq!(coverage.next_piece(2), Some(2));
    for block in (1..130).step_by(2) {
        let start = width + block * BLOCK;
        coverage.revoke(start..start + BLOCK);
        coverage.grant(start..start + BLOCK, true);
    }
    assert!(coverage.partial.is_empty());
    assert!(coverage.includes(width..2 * width));
    coverage.revoke(width..2 * width);
    assert_eq!(coverage.next_piece(0), Some(2));
    coverage.grant(0..BLOCK, true);
    coverage.reset();
    assert_eq!(coverage.next_piece(0), None);
    assert!(coverage.partial.is_empty());
}

#[test]
fn overlapping_updates_agree_with_an_independent_per_block_list() {
    let width = 129 * BLOCK + 1;
    let mut coverage = coverage(width, 2 * width);
    let mut expected = [false; 130];
    for round in 0..521 {
        let first = (73 * round) % expected.len();
        let last = (first + 1 + round % 17).min(expected.len());
        let grant = round % 3 != 1;
        expected[first..last].fill(grant);
        let start = width + first as u64 * BLOCK;
        let end = (width + last as u64 * BLOCK).min(2 * width);
        if grant {
            coverage.grant(start..end, true);
        } else {
            coverage.revoke(start..end);
        }
        for (block, &present) in expected.iter().enumerate() {
            let offset = width + block as u64 * BLOCK;
            assert_eq!(coverage.includes(offset..offset + 1), present);
        }
        assert_eq!(
            coverage.includes(width..2 * width),
            expected.iter().all(|&v| v)
        );
        assert_eq!(
            coverage.next_piece(0),
            expected.contains(&true).then_some(1)
        );
        assert!(!coverage.includes(width - 1..width));
    }
}
