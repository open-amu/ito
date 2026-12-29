//! EOF can disprove a whole candidate, but even a complete sparse extent
//! cannot establish coverage or grant a read.

use super::*;

#[test]
fn a_truncated_payload_or_boundary_excludes_the_piece_but_padding_needs_no_pin() {
    let mut disk = installed(
        BLOCK,
        &[
            payload(1, BLOCK + 3),
            payload(2, 7),
            payload(3, 5),
            padding(13),
        ],
        &[2],
    );
    // The last physical byte needed from the boundary is at BLOCK + 14.
    // The selected payload starts at its own offset zero.
    for (payload, boundary, short) in [
        (7, BLOCK + 15, false),
        (6, BLOCK + 15, true),
        (7, BLOCK + 14, true),
        (8, BLOCK + 16, false),
    ] {
        disk.writer.lengths = vec![(File::Boundary, boundary), (File::Payload(2), payload)];
        assert_eq!(disk.candidate_ends_early(1), Ok(short));
    }
    assert_eq!(
        disk.candidate_ends_early(0),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.candidate_ends_early(2), Err(StoreFailure::OutOfRange));
    assert!(disk.writer.reads.is_empty());
    assert!(!disk.has_data());
    disk.detach().expect("detach");
    assert_eq!(
        disk.candidate_ends_early(1),
        Err(StoreFailure::Unauthorized)
    );
    disk.close().expect("close");
}

#[test]
fn unknown_lengths_require_reads_and_failed_queries_cannot_establish_absence() {
    let mut disk = installed(BLOCK, &[payload(1, BLOCK + 4), payload(2, 1)], &[1]);
    assert_eq!(disk.candidate_ends_early(1), Ok(false));
    disk.writer.lengths.push((File::Payload(1), BLOCK + 4));
    assert_eq!(disk.candidate_ends_early(1), Ok(false));
    for file in [File::Payload(1), File::Boundary] {
        disk.writer.fail_length = Some(file);
        assert_eq!(disk.candidate_ends_early(1), Err(StoreFailure::Unavailable));
    }
    disk.writer.fail_length = None;
    disk.writer.lengths[0].1 = BLOCK + 3;
    assert_eq!(disk.candidate_ends_early(0), Ok(false));
    assert_eq!(disk.candidate_ends_early(1), Ok(true));
    assert!(disk.writer.reads.is_empty());
    assert!(!disk.has_data());
    disk.close().expect("close");
}
