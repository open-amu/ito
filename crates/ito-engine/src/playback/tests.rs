//! The first failure past each independent bound remains distinguishable.

use super::*;
use ito_domain::{DomainError, FileId, FileManifest, LayoutEntry, ManifestId};

fn span(bytes: u64, width: u64) -> FileSpan {
    let file_id = FileId::new(1).expect("file");
    FileManifest::new(
        ManifestId::new(2).expect("manifest"),
        width,
        &[LayoutEntry::Payload { file_id, bytes }],
    )
    .expect("layout")
    .file(file_id)
    .expect("payload")
}

#[test]
fn each_budget_accepts_its_last_unit_and_rejects_the_next() {
    let file = span(WINDOW_BYTES + 1, 16384);
    assert!(plan_range(file, 0, 8 << 20).is_ok());
    assert_eq!(
        plan_range(file, 0, (8 << 20) + 1),
        Err(PlanError::PlaybackLimit(PlaybackLimit::WindowBytes))
    );
    let tiny = span(WINDOW_PIECES + 1, 1);
    assert!(plan_range(tiny, 0, 1024).is_ok());
    assert_eq!(
        plan_range(tiny, 0, 1025),
        Err(PlanError::PlaybackLimit(PlaybackLimit::WindowPieces))
    );
    assert!(plan_range(span(PIECE_BYTES, PIECE_BYTES), 0, 1).is_ok());
    assert_eq!(
        plan_range(span(PIECE_BYTES + 1, PIECE_BYTES + 1), 0, 1),
        Err(PlanError::PlaybackLimit(PlaybackLimit::PieceBytes))
    );
    let last = i64::from(u32::MAX);
    let far = span(u64::from(u32::MAX) + 2, 1);
    assert!(plan_range(far, last, 1).is_ok());
    assert_eq!(
        plan_range(far, last + 1, 1),
        Err(PlanError::PlaybackLimit(PlaybackLimit::PieceIndex))
    );
}

#[test]
fn only_actual_piece_lengths_count_and_signed_coordinates_must_fit() {
    let file = span(PIECE_BYTES + 4, PIECE_BYTES + 1);
    assert!(plan_range(file, PIECE_BYTES as i64 + 1, 3).is_ok());
    for (offset, length) in [(-1, 1), (0, -1), (0, 0), (PIECE_BYTES as i64 + 1, 4)] {
        assert_eq!(
            plan_range(file, offset, length),
            Err(PlanError::Domain(DomainError::InvalidRange))
        );
    }
    assert_eq!(
        plan_range(file, i64::MAX, 1),
        Err(PlanError::Domain(DomainError::RangeOverflow))
    );
}

#[test]
fn a_small_window_can_cross_the_middle_of_two_full_length_pieces() {
    for width in [8 << 20, 16 << 20, 32 << 20, 128 << 20, 32_767 * 16_384] {
        let source = span(2 * width, width);
        let range = plan_range(source, width as i64 - 1, 2).expect("two verified slices");
        assert_eq!(range.piece_indices(), 0..2);
        assert_eq!(range.slices().count(), 2);
    }
}
