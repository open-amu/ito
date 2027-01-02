//! Every requested byte has one destination. Only selected data uses
//! file-relative offsets, while padding has no physical representation.

use super::*;

#[test]
fn a_selected_piece_routes_both_unselected_neighbors_and_never_opens_their_payloads() {
    let mut disk = installed(
        2 * BLOCK,
        &[
            payload(8, BLOCK + 2),
            payload(9, 4),
            payload(7, 0),
            padding(3),
            payload(1, BLOCK - 11),
            payload(2, BLOCK + 2),
        ],
        &[9, 7, 1],
    );
    let mut second = vec![b'c'; SIZE];
    second[..9].copy_from_slice(b"LLbbbb\0\0\0");
    second[SIZE - 2..].copy_from_slice(b"RR");
    disk.write(BLOCK, &second).expect("second block first");
    assert_eq!(
        disk.writer.writes,
        [
            (File::Boundary, BLOCK, b"LL".to_vec()),
            (File::Payload(9), 0, b"bbbb".to_vec()),
            (File::Payload(1), 0, vec![b'c'; SIZE - 11]),
            (File::Boundary, 2 * BLOCK - 2, b"RR".to_vec()),
        ]
    );
    denied(&mut disk, BLOCK - 1, 2, StoreFailure::Unavailable);
    disk.write(0, &vec![b'a'; SIZE])
        .expect("boundary-only neighbor block");
    assert_eq!(
        disk.writer.writes.last(),
        Some(&(File::Boundary, 0, vec![b'a'; SIZE]))
    );
    let mut bytes = vec![0xff; SIZE];
    disk.read(BLOCK, &mut bytes).expect("piece readback");
    assert_eq!(bytes, second);
    assert_eq!(
        disk.writer.reads,
        [
            (File::Boundary, BLOCK, 2),
            (File::Payload(9), 0, 4),
            (File::Payload(1), 0, SIZE - 11),
            (File::Boundary, 2 * BLOCK - 2, 2),
        ]
    );
    disk.read(BLOCK - 1, &mut bytes[..11]).expect("two blocks");
    assert_eq!(&bytes[..11], b"aLLbbbb\0\0\0c");

    // A neighboring piece with no selected bytes grants no boundary access.
    denied(&mut disk, 2 * BLOCK, 1, StoreFailure::Unauthorized);
    assert_eq!(
        disk.write(2 * BLOCK, &second),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.writer.writes.len(), 5);
    disk.close().expect("release");
}

#[test]
fn a_short_last_piece_uses_the_remaining_file_length_and_rejects_partial_or_extra_bytes() {
    let mut disk = installed(
        BLOCK,
        &[payload(1, BLOCK - 6), padding(2), payload(2, 14)],
        &[1, 2],
    );
    let mut first = vec![5; SIZE];
    first[SIZE - 6..SIZE - 4].fill(0);
    for count in [0, 1, 9, 11, SIZE] {
        assert_eq!(
            disk.write(BLOCK, &first[..count]),
            Err(StoreFailure::OutOfRange)
        );
    }
    assert!(!disk.has_data());
    assert!(disk.writer.writes.is_empty());
    disk.write(BLOCK, b"short tail")
        .expect("ten remaining bytes");
    assert_eq!(
        disk.writer.writes,
        [(File::Payload(2), 4, b"short tail".to_vec())]
    );
    disk.write(0, &first).expect("first piece");
    let mut tail = [0; 10];
    disk.read(BLOCK, &mut tail).expect("short readback");
    assert_eq!(&tail, b"short tail");
    denied(&mut disk, BLOCK, 11, StoreFailure::OutOfRange);
    denied(&mut disk, BLOCK - 1, 2, StoreFailure::OutOfRange);
    disk.close().expect("release");
}

#[test]
fn only_zero_padding_can_be_supplied_or_omitted_and_no_write_is_needed_to_read_it() {
    let mut disk = installed(2 * BLOCK, &[payload(1, 4), padding(2 * BLOCK - 4)], &[1]);
    let mut block = vec![0xff; SIZE];
    disk.read(BLOCK, &mut block).expect("padding-only block");
    assert_eq!(block, vec![0; SIZE]);
    denied(&mut disk, 3, 2, StoreFailure::Unavailable);
    assert_eq!(disk.write(0, b"xyz"), Err(StoreFailure::OutOfRange));
    assert_eq!(disk.write(0, b"data\0!"), Err(StoreFailure::InvalidPlan));
    assert!(!disk.has_data());
    assert!(disk.writer.writes.is_empty());
    disk.write(0, b"data").expect("v2 omitted padding");
    disk.read(0, &mut block).expect("v1 padded readback");
    assert_eq!(&block[..4], b"data");
    assert!(block[4..].iter().all(|&byte| byte == 0));
    block[SIZE - 1] = 1;
    assert_eq!(disk.write(0, &block), Err(StoreFailure::InvalidPlan));
    block[SIZE - 1] = 0;
    disk.write(0, &block).expect("full padded block");
    disk.write(0, b"xyzw\0")
        .expect("partially supplied padding");
    block.fill(0);
    disk.write(BLOCK, &block).expect("padding has no target");
    assert_eq!(
        disk.writer.writes,
        [
            (File::Payload(1), 0, b"data".to_vec()),
            (File::Payload(1), 0, b"data".to_vec()),
            (File::Payload(1), 0, b"xyzw".to_vec()),
        ]
    );
    disk.close().expect("release");
}

#[test]
fn selecting_an_empty_file_never_grants_a_neighboring_piece_or_padding() {
    let mut disk = installed(BLOCK, &[payload(1, 10), payload(2, 0), padding(5)], &[2]);
    assert!(disk.has_payloads());
    denied(&mut disk, 0, 10, StoreFailure::Unauthorized);
    denied(&mut disk, 10, 5, StoreFailure::Unauthorized);
    assert_eq!(disk.write(0, &[0; 15]), Err(StoreFailure::Unauthorized));
    assert!(!disk.has_data());
    assert!(disk.writer.writes.is_empty());
    disk.close().expect("release");
}

#[test]
fn thousands_of_adjacent_unselected_slots_use_one_boundary_transfer_per_block() {
    const COUNT: usize = 8193;
    let entries = (1..=COUNT as u64)
        .map(|number| payload(number, 1))
        .collect::<Vec<_>>();
    let last = COUNT as u64;
    let mut disk = installed(BLOCK, &entries, &[last, 1]);
    let bytes: Vec<u8> = (0..COUNT).map(|index| index as u8).collect();
    disk.write(0, &bytes).expect("one short block");
    assert_eq!(disk.writer.writes.len(), 3);
    assert_eq!(
        disk.writer.writes[1],
        (File::Boundary, 1, bytes[1..COUNT - 1].to_vec())
    );
    let mut read = vec![0; COUNT];
    disk.read(0, &mut read).expect("coalesced readback");
    assert_eq!(read, bytes);
    assert_eq!(
        disk.writer.reads,
        [
            (File::Payload(1), 0, 1),
            (File::Boundary, 1, COUNT - 2),
            (File::Payload(last), 0, 1),
        ]
    );
    disk.close().expect("release");
}

#[test]
fn merged_blocks_of_one_piece_are_written_and_read_in_single_requests() {
    let mut disk = installed(4 * BLOCK, &[payload(1, 8 * BLOCK)], &[1]);
    let bytes: Vec<u8> = (0..3 * SIZE).map(|n| (n / SIZE) as u8 + 1).collect();
    disk.write(BLOCK, &bytes).expect("three blocks");
    assert_eq!(
        disk.writer.writes,
        [(File::Payload(1), BLOCK, bytes.clone())]
    );
    let mut readback = vec![0; 3 * SIZE];
    disk.read(BLOCK, &mut readback)
        .expect("three covered blocks");
    assert_eq!(readback, bytes);
    assert_eq!(disk.writer.reads, [(File::Payload(1), BLOCK, 3 * SIZE)]);
    denied(&mut disk, 0, 2 * SIZE, StoreFailure::Unavailable);
    denied(&mut disk, 3 * BLOCK, 2 * SIZE, StoreFailure::OutOfRange);
    let crossing = vec![1; 2 * SIZE];
    assert_eq!(
        disk.write(3 * BLOCK, &crossing),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(disk.writer.writes.len(), 1);
    disk.close().expect("release");
}

#[test]
fn a_merged_write_validates_every_block_before_touching_a_file() {
    let mut disk = installed(
        2 * BLOCK,
        &[payload(1, BLOCK + 4), padding(BLOCK - 4)],
        &[1],
    );
    let mut bytes = vec![3; 2 * SIZE];
    bytes[SIZE + 4..].fill(0);
    bytes[2 * SIZE - 1] = 1;
    assert_eq!(disk.write(0, &bytes), Err(StoreFailure::InvalidPlan));
    assert_eq!(
        disk.write(0, &bytes[..SIZE + 3]),
        Err(StoreFailure::OutOfRange)
    );
    assert!(disk.writer.writes.is_empty());
    assert!(!disk.has_data());
    disk.write(0, &bytes[..SIZE + 4]).expect("omitted padding");
    disk.close().expect("release");
}

#[test]
fn a_failed_block_keeps_only_the_blocks_written_before_it() {
    let mut disk = installed(2 * BLOCK, &[payload(1, BLOCK), payload(2, BLOCK)], &[1, 2]);
    disk.writer.fail_write = Some(File::Payload(2));
    let bytes = vec![9; 2 * SIZE];
    assert_eq!(disk.write(0, &bytes), Err(StoreFailure::OutcomeUnknown));
    let mut first = vec![0; SIZE];
    disk.read(0, &mut first).expect("complete first block");
    assert_eq!(first, bytes[..SIZE]);
    denied(&mut disk, BLOCK, SIZE, StoreFailure::Unavailable);
    denied(&mut disk, 0, 2 * SIZE, StoreFailure::Unavailable);
    disk.close().expect("release");
}

#[test]
fn a_block_shared_by_two_files_is_covered_only_after_both_shares_are_written() {
    let entries = [payload(1, BLOCK + 4), payload(2, 3 * BLOCK - 4)];
    let mut disk = installed(4 * BLOCK, &entries, &[1, 2]);
    disk.writer.fail_write = Some(File::Payload(2));
    let bytes: Vec<u8> = (0..3 * SIZE).map(|n| (n % 251) as u8).collect();
    assert_eq!(disk.write(0, &bytes), Err(StoreFailure::OutcomeUnknown));
    assert_eq!(
        disk.writer.writes[0],
        (File::Payload(1), 0, bytes[..SIZE + 4].to_vec())
    );
    let mut first = vec![0; SIZE];
    disk.read(0, &mut first).expect("written by one file");
    assert_eq!(first, bytes[..SIZE]);
    denied(&mut disk, BLOCK, SIZE, StoreFailure::Unavailable);
    disk.writer.fail_write = None;
    disk.write(0, &bytes).expect("retry");
    assert_eq!(disk.writer.writes.len(), 4);
    assert_eq!(
        disk.writer.writes[3],
        (File::Payload(2), 0, bytes[SIZE + 4..].to_vec())
    );
    let mut all = vec![0; 3 * SIZE];
    disk.read(0, &mut all).expect("both shares written");
    assert_eq!(all, bytes);
    disk.close().expect("release");
}

#[test]
fn a_read_probe_discards_restored_bytes_and_never_reads_through_missing_pins() {
    use writer::Root;

    let mut disk = installed(BLOCK, &[payload(1, 8)], &[1]);
    disk.write(0, b"abcdefgh").expect("covered");
    let mut bytes = [0xa5; 4];
    disk.writer.root = Root::Returning;
    assert_eq!(disk.read(2, &mut bytes), Err(StoreFailure::Unavailable));
    assert_eq!(bytes, [0; 4]);
    assert!(!disk.read_failure_persists(2, &mut bytes));
    assert_eq!(bytes, [0; 4]);
    let range = (File::Payload(1), 2, 4);
    assert_eq!(disk.writer.reads, [range; 2]);

    disk.writer.fail_read = Some(File::Payload(1));
    assert_eq!(disk.read(2, &mut bytes), Err(StoreFailure::Unavailable));
    assert!(disk.read_failure_persists(2, &mut bytes));
    assert_eq!(bytes, [0; 4]);
    assert_eq!(disk.writer.reads, [range; 4]);

    disk.writer.root = Root::Missing;
    assert!(!disk.read_failure_persists(2, &mut bytes));
    assert_eq!(disk.writer.reads, [range; 4]);
    assert_eq!(disk.writer.writes.len(), 1);
    disk.close().expect("release");
}
