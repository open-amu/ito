//! Each verified piece contributes only its intersection with a selected
//! payload. The same bitmap can give different counts to adjacent files.

use super::*;
use crate::FileProgress;

fn row(file: u64, verified_bytes: Option<u64>) -> FileProgress {
    FileProgress {
        file_id: id(file),
        verified_bytes,
    }
}

#[test]
fn a_boundary_piece_counts_only_payload_bytes_and_never_selects_its_neighbour() {
    let manifest = content();
    let choice = request(&manifest, &[id(8), id(4)]);
    // Piece 0 contains two unselected bytes, one padding byte and
    // one byte of file 4. Piece 1 splits evenly between files 4 and 8.
    for (pieces, first, second) in [
        ([false, false, false], 0, 0),
        ([true, false, false], 1, 0),
        ([false, true, false], 2, 2),
        ([true, false, true], 1, 3),
        ([true, true, true], 3, 5),
    ] {
        assert_eq!(
            &*choice
                .file_progress(Some(&pieces))
                .expect("filtered picker"),
            &[row(4, Some(first)), row(8, Some(second))]
        );
    }
    assert_eq!(
        &*choice.file_progress(None).expect("no sample"),
        &[row(4, None), row(8, None)]
    );
    for pieces in [&[true, true][..], &[true; 4]] {
        assert_eq!(
            choice.file_progress(Some(pieces)),
            Err(UnconfirmedSelection)
        );
    }
}

#[test]
fn an_empty_file_stays_selected_and_a_short_last_piece_never_wraps() {
    let manifest = FileManifest::new(
        manifest_id(1),
        u64::MAX - 1,
        &[payload(2, u64::MAX), payload(1, 0)],
    )
    .expect("maximum layout");
    let choice = request(&manifest, &[id(2), id(1)]);
    assert_eq!(
        &*choice.file_progress(None).expect("no sample"),
        &[row(1, None), row(2, None)]
    );
    for (pieces, bytes) in [([false, true], 1), ([true, true], u64::MAX)] {
        assert_eq!(
            &*choice.file_progress(Some(&pieces)).expect("checked length"),
            &[row(1, Some(0)), row(2, Some(bytes))]
        );
    }
}
