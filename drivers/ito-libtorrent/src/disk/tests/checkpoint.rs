//! Reading a restart candidate uses only the installed routing and pins.
//! The read itself must never mark a physical block covered.

use super::*;

#[test]
fn a_candidate_joins_unselected_edges_padding_and_payload_without_granting_coverage() {
    let mut disk = installed(
        BLOCK,
        &[
            payload(1, BLOCK + 2),
            payload(2, 4),
            padding(3),
            payload(3, 2),
        ],
        &[2],
    );
    disk.writer.writes = vec![
        (File::Payload(2), 0, b"test".to_vec()),
        (File::Boundary, BLOCK, b"LL1234567RR".to_vec()),
    ];
    for (piece, error) in [
        (0, StoreFailure::Unauthorized),
        (2, StoreFailure::OutOfRange),
    ] {
        assert_eq!(disk.read_candidate(piece), Err(error));
    }
    assert!(disk.writer.reads.is_empty());
    assert_eq!(
        disk.read_candidate(1).expect("selected last piece"),
        b"LLtest\0\0\0RR"
    );
    assert_eq!(
        disk.writer.reads,
        [
            (File::Boundary, BLOCK, 2),
            (File::Payload(2), 0, 4),
            (File::Boundary, BLOCK + 9, 2),
        ]
    );
    assert!(!disk.has_data());
    denied(&mut disk, BLOCK, 11, StoreFailure::Unavailable);
    disk.detach().expect("retire mapping");
    assert_eq!(disk.read_candidate(1), Err(StoreFailure::Unauthorized));
    assert_eq!(disk.writer.reads.len(), 3);
    disk.close().expect("close");
}

#[test]
fn an_unreadable_neighbor_leaves_no_buffer_or_partial_coverage_for_another_consumer() {
    let mut disk = installed(BLOCK, &[payload(1, 4), payload(2, 1)], &[1]);
    disk.writer.fail_read = Some(File::Boundary);
    assert_eq!(disk.read_candidate(0), Err(StoreFailure::Unavailable));
    assert_eq!(
        disk.writer.reads,
        [(File::Payload(1), 0, 4), (File::Boundary, 4, 1)]
    );
    assert!(!disk.has_data());
    denied(&mut disk, 0, 4, StoreFailure::Unavailable);
    assert!(disk.writer.writes.is_empty());
    disk.close().expect("close");
}

#[test]
fn only_the_submitted_piece_can_cover_valid_blocks_without_rewriting_payload_or_edges() {
    let mut disk = installed(
        BLOCK,
        &[payload(1, BLOCK + 2), payload(2, 4), padding(1)],
        &[1],
    );
    disk.writer.writes = vec![
        (File::Payload(1), BLOCK, b"ab".to_vec()),
        (File::Boundary, BLOCK + 2, b"edge".to_vec()),
    ];
    let candidate = disk.read_candidate(1).expect("whole candidate");
    assert_eq!(candidate, b"abedge\0");
    assert_eq!(
        disk.write_candidate(1, BLOCK, b"abedge!"),
        Err(StoreFailure::InvalidPlan)
    );
    denied(&mut disk, BLOCK, 7, StoreFailure::Unavailable);
    disk.write_candidate(1, BLOCK, &candidate)
        .expect("coverage");
    assert_eq!(disk.writer.writes.len(), 2);
    // The second read must still see a changed byte on the pin.
    disk.writer
        .writes
        .push((File::Payload(1), BLOCK, b"X".to_vec()));
    let mut hash = [0; 7];
    disk.read(BLOCK, &mut hash).expect("hash");
    assert_eq!(&hash, b"Xbedge\0");
    disk.write_candidate(1, 0, &[4; SIZE])
        .expect("different piece");
    assert_eq!(disk.writer.writes.len(), 4);
    disk.flush().expect("seal");
    assert_eq!(disk.writer.flushes, 1);
    disk.close().expect("release");
}
