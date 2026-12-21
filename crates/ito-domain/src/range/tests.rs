//! Compare every delivered byte with an independent integer-division oracle.
//! Padding and neighbors can shift offsets but must never enlarge a delivery.

use super::{ByteRange, PieceMap};
use crate::{
    FileId, FileManifest, FileSpan, LayoutEntry, ManifestId,
    TransitionError::{InvalidRange, RangeOverflow},
};
use alloc::vec::Vec;

fn file_id(number: u64) -> FileId {
    FileId::new(number).expect("fixture file")
}

fn payload(number: u64, bytes: u64) -> LayoutEntry {
    LayoutEntry::Payload {
        file_id: file_id(number),
        bytes,
    }
}

fn span(width: u64, entries: &[LayoutEntry]) -> FileSpan {
    let manifest_id = ManifestId::new(8).expect("fixture manifest");
    FileManifest::new(manifest_id, width, entries)
        .expect("fixture layout")
        .file(file_id(2))
        .expect("fixture target")
}

fn range(start: u64, end: u64) -> ByteRange {
    ByteRange::new(start, end).expect("fixture range")
}

#[test]
fn negative_empty_and_reversed_requests_never_address_a_byte() {
    for (offset, length) in [
        (-1, 4),
        (2, -1),
        (0, 0),
        (i64::MIN, i64::MAX),
        (1, i64::MIN),
    ] {
        assert_eq!(ByteRange::from_signed(offset, length), Err(InvalidRange));
    }
    for (start, end) in [(1, 0), (4, 4), (u64::MAX, u64::MAX)] {
        assert_eq!(ByteRange::new(start, end), Err(InvalidRange));
    }
    assert_eq!(ByteRange::from_offset(u64::MAX, 0), Err(InvalidRange));
}

#[test]
fn each_endpoint_must_fit_its_original_coordinate_system() {
    let signed_max = i64::MAX as u64;
    assert_eq!(
        ByteRange::from_signed(1, i64::MAX - 1),
        Ok(range(1, signed_max))
    );
    assert_eq!(ByteRange::from_signed(1, i64::MAX), Err(RangeOverflow));
    assert_eq!(
        ByteRange::from_offset(1, u64::MAX - 1),
        Ok(range(1, u64::MAX))
    );
    assert_eq!(ByteRange::from_offset(1, u64::MAX), Err(RangeOverflow));
}

#[test]
fn a_byte_past_the_payload_rejects_the_whole_request_even_in_a_shared_piece() {
    let empty = span(8, &[payload(1, 3), payload(2, 0), payload(3, 5)]);
    assert_eq!(PieceMap::new(empty, range(0, 1)), Err(InvalidRange));
    let file = span(8, &[payload(1, 3), payload(2, 2), payload(3, 3)]);
    for request in [range(0, 3), range(2, 3), range(1, u64::MAX)] {
        assert_eq!(PieceMap::new(file, request), Err(InvalidRange));
    }
    let map = PieceMap::new(file, range(0, 2)).expect("shared piece");
    let cut = map.slices().next().expect("one cut");
    assert_eq!(cut.piece_range(), range(3, 5));
    assert_eq!(cut.file_range(), range(0, 2));
    assert_eq!(cut.piece_length(), 8);
}

#[test]
fn request_boundaries_trim_each_side_without_requesting_a_following_piece() {
    let file = span(4, &[payload(1, 3), payload(2, 8), payload(3, 2)]);
    let full = PieceMap::new(file, range(0, 8)).expect("full file");
    let cuts: Vec<_> = full
        .slices()
        .map(|slice| (slice.piece_index(), slice.file_range(), slice.piece_range()))
        .collect();
    assert_eq!(
        cuts,
        [
            (0, range(0, 1), range(3, 4)),
            (1, range(1, 5), range(0, 4)),
            (2, range(5, 8), range(0, 3)),
        ]
    );
    let middle = PieceMap::new(file, range(1, 5)).expect("aligned request");
    assert_eq!(middle.piece_indices(), 1..2);
    assert_eq!(middle.slices().count(), 1);
}

#[test]
fn padding_shifts_the_payload_and_the_final_piece_uses_its_real_length() {
    let file = span(
        4,
        &[
            payload(1, 1),
            LayoutEntry::Padding { bytes: 3 },
            payload(2, 6),
        ],
    );
    let map = PieceMap::new(file, range(1, 6)).expect("request to EOF");
    assert_eq!(map.piece_indices(), 1..3);
    let last = map.slices().last().expect("short tail");
    assert_eq!(last.piece_length(), 2);
    assert_eq!(last.file_range(), range(4, 6));
    assert_eq!(last.piece_range(), range(0, 2));
}

#[test]
fn clipping_near_the_address_limit_never_forms_a_nominal_piece_end() {
    let file = span(4, &[payload(1, u64::MAX - 2), payload(2, 2)]);
    let map = PieceMap::new(file, range(0, 2)).expect("last two bytes");
    assert_eq!(map.piece_indices(), u64::MAX / 4..u64::MAX.div_ceil(4));
    let last = map.slices().next().expect("one short piece");
    assert_eq!(last.piece_length(), 3);
    assert_eq!(last.piece_range(), range(1, 3));
    assert_eq!(last.file_range(), range(0, 2));
}

#[test]
fn a_huge_request_can_be_abandoned_after_the_first_two_pieces() {
    let file = span(1, &[payload(2, u64::MAX)]);
    let map = PieceMap::new(file, range(0, u64::MAX)).expect("full address space");
    assert_eq!(map.piece_indices(), 0..u64::MAX);
    let mut slices = map.slices();
    for index in [0, 1] {
        assert_eq!(slices.next().expect("next piece").piece_index(), index);
    }
}

fn assert_mapping(file: FileSpan, origin: u64, width: u64, request: ByteRange) {
    let map = PieceMap::new(file, request).expect("valid subrange");
    assert_eq!(map.file(), file);
    assert_eq!(map.file_range(), request);
    let mut indices = map.piece_indices();
    let mut expected = request.start()..request.end();
    for slice in map.slices() {
        assert_eq!(slice.file_id(), file.file_id());
        assert_eq!(slice.manifest_id(), file.manifest_id());
        assert_eq!(indices.next(), Some(slice.piece_index()));
        let source = slice.piece_range();
        let target = slice.file_range();
        assert_eq!(source.length(), target.length());
        assert!(source.end() <= slice.piece_length());
        for offset in 0..target.length() {
            let byte = expected.next().expect("inside request");
            let absolute = origin + byte;
            assert_eq!(byte, target.start() + offset);
            assert_eq!(absolute / width, slice.piece_index());
            assert_eq!(absolute % width, source.start() + offset);
        }
    }
    assert_eq!(expected.next(), None);
    assert_eq!(indices.next(), None);
}

fn assert_layout(width: u64, prefix: u64, padding: u64, size: u64) {
    let mut entries = Vec::from([payload(1, prefix)]);
    if padding > 0 {
        entries.push(LayoutEntry::Padding { bytes: padding });
    }
    entries.push(payload(2, size));
    let file = span(width, &entries);
    for start in 0..size {
        for end in start + 1..=size {
            assert_mapping(file, prefix + padding, width, range(start, end));
        }
    }
}

#[test]
fn every_small_subrange_maps_each_requested_byte_exactly_once_in_order() {
    for width in 1..=8 {
        for prefix in 1..=8 {
            for padding in 0..width {
                for size in 1..=10 {
                    assert_layout(width, prefix, padding, size);
                }
            }
        }
    }
}
