//! A short last block and the next piece need disjoint coverage even
//! when the physical bytes fall in one aligned 16 KiB range.

use super::*;

#[test]
fn writing_one_odd_piece_never_covers_either_neighbor_or_allows_a_cross_piece_transfer() {
    for width in [1, BLOCK - 1, BLOCK + 1] {
        let tail = width.min(3);
        let total = 2 * width + tail;
        let mut disk = installed(width, &[payload(1, total)], &[1]);
        let bytes = vec![6; width as usize];
        disk.write(width, &bytes).expect("only the middle piece");
        assert_eq!(disk.next_candidate(0), Some(1));
        assert_eq!(disk.next_candidate(1), Some(1));
        assert_eq!(disk.next_candidate(2), None);
        for offset in [width - 1, 2 * width - 1] {
            assert_eq!(disk.write(offset, b"ab"), Err(StoreFailure::OutOfRange));
            denied(&mut disk, offset, 2, StoreFailure::OutOfRange);
        }
        for offset in [width - 1, 2 * width] {
            denied(&mut disk, offset, 1, StoreFailure::Unavailable);
        }
        assert_eq!(disk.writer.writes.len(), 1);
        let mut copy = vec![0; bytes.len()];
        disk.read(width, &mut copy).expect("covered");
        assert_eq!(copy, bytes);

        let end = &b"end"[..tail as usize];
        assert_eq!(
            disk.write(2 * width, &end[..end.len() - 1]),
            Err(StoreFailure::OutOfRange)
        );
        assert_eq!(disk.writer.writes.len(), 1);
        disk.write(2 * width, end).expect("exact tail");
        assert_eq!(disk.next_candidate(2), Some(2));
        assert_eq!(disk.next_candidate(3), None);
        let mut copy = vec![0; end.len()];
        disk.read(2 * width, &mut copy).expect("last piece");
        assert_eq!(copy, end);
        denied(&mut disk, total, 1, StoreFailure::OutOfRange);
        denied(&mut disk, 0, 1, StoreFailure::Unavailable);
        disk.close().expect("release");
    }
}

#[test]
fn a_candidate_covers_only_its_submitted_blocks_and_a_neighbor_still_needs_a_write() {
    let width = BLOCK + 1;
    let mut disk = installed(width, &[payload(1, 2 * width + 1)], &[1]);
    disk.writer.writes = vec![(File::Payload(1), width, vec![9; width as usize])];
    let bytes = disk.read_candidate(1).expect("pinned copy");
    assert_eq!(bytes, vec![9; width as usize]);
    assert!(!disk.has_data());
    disk.write_candidate(1, width + BLOCK, &bytes[SIZE..])
        .expect("odd last block");
    let mut saved = [0];
    disk.read(width + BLOCK, &mut saved).expect("tail only");
    assert_eq!(saved, [9]);
    denied(&mut disk, width, SIZE, StoreFailure::Unavailable);
    denied(&mut disk, 2 * width, 1, StoreFailure::Unavailable);
    disk.write_candidate(1, width, &bytes[..SIZE])
        .expect("first block");
    assert_eq!(disk.writer.writes.len(), 1);
    disk.clear(1).expect("coverage survives a failed hash");
    let mut copy = vec![0; bytes.len()];
    disk.read(width, &mut copy).expect("hash again");
    assert_eq!(copy, bytes);
    disk.write_candidate(1, 2 * width, b"x")
        .expect("new transfer");
    assert_eq!(
        disk.writer.writes[1..],
        [(File::Payload(1), 2 * width, b"x".to_vec())]
    );
    disk.close().expect("release");
}

#[test]
fn a_failed_tail_rewrite_revokes_just_that_block_and_keeps_the_next_piece_readable() {
    let width = BLOCK + 1;
    let entries = [payload(1, width + BLOCK), payload(2, 1), payload(3, 1)];
    let mut disk = installed(width, &entries, &[1, 2, 3]);
    disk.write(width, &vec![4; width as usize]).expect("old");
    disk.write(2 * width, b"x").expect("neighbor");
    disk.writer.fail_write = Some(File::Payload(2));
    assert_eq!(
        disk.write(width, &vec![6; width as usize]),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(disk.has_data());
    denied(&mut disk, width + BLOCK, 1, StoreFailure::Unavailable);
    denied(&mut disk, width, width as usize, StoreFailure::Unavailable);
    let mut block = [0; SIZE];
    disk.read(width, &mut block).expect("committed first block");
    assert_eq!(block, [6; SIZE]);
    let mut neighbor = [0];
    disk.read(2 * width, &mut neighbor).expect("neighbor");
    assert_eq!(&neighbor, b"x");
    assert_eq!(disk.next_candidate(2), Some(2));
    disk.close().expect("release");
}

#[test]
fn an_incomplete_shared_block_cannot_be_staged_and_replay_uses_the_original_absolute_edge() {
    let width = BLOCK + 1;
    let entries = [payload(1, width + 2), payload(2, width - 2), payload(3, 1)];
    let mut disk = installed(width, &entries, &[1, 3]);
    let next = choice(&disk.manifest, &[2, 3]);
    let mut bytes = vec![7; width as usize];
    bytes[..2].copy_from_slice(b"ab");
    bytes[SIZE] = b'z';
    disk.write(width + BLOCK, &bytes[SIZE..]).expect("end");
    disk.writer.fail_write = Some(File::Boundary);
    assert_eq!(
        disk.write(width, &bytes[..SIZE]),
        Err(StoreFailure::OutcomeUnknown)
    );
    denied(&mut disk, width, 2, StoreFailure::Unavailable);
    disk.begin_reselection(&next).expect("fence");
    assert!(!disk.stage_verified(1, &next).expect("missing block"));
    assert!(disk.writer.reads.is_empty());
    disk.cancel_reselection(&next).expect("retain coverage");

    disk.writer.fail_write = None;
    disk.write(width, &bytes[..SIZE]).expect("complete block");
    let calls = disk.writer.writes.len();
    disk.begin_reselection(&next).expect("fence");
    assert!(disk.stage_verified(1, &next).expect("verified"));
    assert_eq!(
        disk.writer.writes[calls..],
        [(File::Boundary, width, b"ab".to_vec())]
    );
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    assert!(!disk.has_data());
    assert_eq!(disk.next_staged(), Some(1));
    let replay = disk.read_staged(1).expect("saved");
    assert_eq!(replay, bytes);
    assert_eq!(disk.next_staged(), None);
    denied(&mut disk, width + BLOCK, 1, StoreFailure::Unavailable);
    disk.write(width, &replay).expect("new mapping");
    assert_eq!(
        disk.writer.writes[calls + 1..],
        [
            (File::Boundary, width, b"ab".to_vec()),
            (File::Payload(2), 0, bytes[2..].to_vec()),
        ]
    );
    denied(&mut disk, 2 * width, 1, StoreFailure::Unavailable);
    disk.close().expect("release");
}

#[test]
fn odd_piece_tails_at_word_page_and_piece_count_limits_have_distinct_coverage_bits() {
    let count = 2_097_152_u32;
    let width = BLOCK + 1;
    let total = u64::from(count) * width;
    let mut disk = installed(width, &[payload(1, total)], &[1]);
    let pieces = [0, 31, 32, 16_383, 16_384, count - 1];
    for piece in pieces {
        let start = u64::from(piece) * width;
        disk.write(start + BLOCK, b"a").expect("one tail bit");
        disk.write(start + BLOCK, b"b").expect("same bit again");
    }
    let mut from = 0;
    for piece in pieces {
        assert_eq!(disk.next_candidate(from), Some(piece));
        let start = u64::from(piece) * width;
        denied(&mut disk, start, SIZE, StoreFailure::Unavailable);
        let mut tail = [0];
        disk.read(start + BLOCK, &mut tail).expect("isolated bit");
        assert_eq!(&tail, b"b");
        from = piece + 1;
    }
    assert_eq!(disk.next_candidate(count), None);
    assert_eq!(disk.next_candidate(u32::MAX), None);
    assert_eq!(disk.write(total, b"c"), Err(StoreFailure::OutOfRange));
    disk.close().expect("release");
    let extra = layout(width, &[payload(1, total + 1)]);
    assert_eq!(
        ManagedDisk::new(Writer::new(), &extra, EDGE).err(),
        Some(StoreFailure::OutOfRange)
    );
}

#[test]
fn an_odd_piece_after_four_billion_blocks_cannot_alias_the_first_piece() {
    let width = 8_192 * BLOCK - 1;
    let index = 524_288_u32;
    let high = u64::from(index) * width;
    let mut disk = installed(width, &[payload(1, high + width)], &[1]);
    // The first logical block of this piece has index exactly 2^32.
    disk.write(high, &[7; SIZE]).expect("high block");
    assert_eq!(disk.next_candidate(0), Some(index));
    denied(&mut disk, 0, 1, StoreFailure::Unavailable);
    disk.write(0, &[4; SIZE]).expect("low block");
    disk.writer.fail_write = Some(File::Payload(1));
    assert_eq!(
        disk.write(high, &[9; SIZE]),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert_eq!(disk.next_candidate(0), Some(0));
    assert_eq!(disk.next_candidate(1), None);
    denied(&mut disk, high, 1, StoreFailure::Unavailable);
    let mut byte = [0];
    disk.read(0, &mut byte).expect("unaffected low block");
    assert_eq!(byte, [4]);
    disk.close().expect("release");
}
