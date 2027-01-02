//! Reselection can move bytes between a payload and its two boundary
//! neighbors. The move alone never establishes coverage or a valid hash.

mod failures;
mod paths;
mod permutations;

use std::sync::atomic::Ordering;

use super::*;

#[test]
fn a_direct_exchange_neither_proves_access_nor_consumes_the_candidate() {
    use ito_ports::files::PayloadExchange;

    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1]);
    let next = choice(&disk.manifest, &[2]);
    let previous = disk
        .writer
        .installed
        .as_ref()
        .expect("old pins")
        .closed
        .clone();
    let pins = Pins::for_selection(&next);
    let candidate = pins.closed.clone();
    assert_eq!(disk.check_pins(), Err(StoreFailure::Unauthorized));
    let pins = match disk.prepare_exchange(&next, pins, false).expect("granted") {
        PayloadExchange::Direct(pins) => pins,
        _ => panic!("an adapter without preparation needs direct installation"),
    };
    assert!(!previous.load(Ordering::SeqCst));
    assert!(!candidate.load(Ordering::SeqCst));
    disk.install(&next, pins).expect("install once");
    assert!(previous.load(Ordering::SeqCst));
    assert!(!candidate.load(Ordering::SeqCst));
    disk.close().expect("close");
    assert!(candidate.load(Ordering::SeqCst));
}

#[test]
fn only_retiring_slices_move_and_the_new_group_must_rewrite_before_reads() {
    let mut disk = installed(
        BLOCK,
        &[
            payload(4, 2),
            payload(1, 2),
            payload(3, 2),
            payload(2, 2),
            padding(3),
        ],
        &[4, 3],
    );
    let old = disk.writer.installed.as_ref().expect("pins").closed.clone();
    disk.write(0, b"abcdefgh").expect("unpadded block");
    let next = choice(&disk.manifest, &[1, 3]);
    let writes = disk.writer.writes.len();
    disk.begin_reselection(&next).expect("fenced");
    assert_eq!(disk.next_candidate(0), Some(0));
    assert_eq!(disk.next_candidate(1), None);
    assert!(disk.stage_verified(0, &next).expect("have"));
    assert_eq!(disk.writer.reads, [(File::Payload(4), 0, 2)]);
    assert_eq!(
        &disk.writer.writes[writes..],
        [(File::Boundary, 0, b"ab".to_vec())]
    );
    assert!(!old.load(Ordering::SeqCst));
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
    assert_eq!(disk.write(0, b"abcdefgh"), Err(StoreFailure::Unauthorized));
    denied(&mut disk, 0, 8, StoreFailure::Unauthorized);
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    assert!(old.load(Ordering::SeqCst));
    assert!(!disk.has_data());
    assert_eq!(disk.next_candidate(0), None);
    assert_eq!(disk.next_staged(), Some(0));
    denied(&mut disk, 0, 8, StoreFailure::Unavailable);
    assert_eq!(disk.write(0, b"abcdefgh"), Err(StoreFailure::Unauthorized));
    let bytes = disk.read_staged(0).expect("candidate");
    assert_eq!(disk.next_staged(), None);
    assert_eq!(bytes, b"abcdefgh\0\0\0");
    assert_eq!(
        &disk.writer.reads[1..],
        [
            (File::Boundary, 0, 2),
            (File::Boundary, 2, 2),
            (File::Payload(3), 0, 2),
            (File::Boundary, 6, 2),
        ]
    );
    assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
    denied(&mut disk, 0, 8, StoreFailure::Unavailable);
    let before = disk.writer.writes.len();
    disk.write(0, &bytes).expect("replay");
    assert_eq!(
        &disk.writer.writes[before..],
        [
            (File::Boundary, 0, b"ab".to_vec()),
            (File::Payload(1), 0, b"cd".to_vec()),
            (File::Payload(3), 0, b"ef".to_vec()),
            (File::Boundary, 6, b"gh".to_vec()),
        ]
    );
    let mut check = vec![0xad; bytes.len()];
    disk.read(0, &mut check).expect("native hash input");
    assert_eq!(check, bytes);
    disk.close().expect("close");
}

#[test]
fn partial_blocks_unselected_pieces_and_missing_hash_proofs_do_not_survive() {
    let mut disk = installed(
        2 * BLOCK,
        &[
            payload(1, 2 * BLOCK),
            payload(2, 4 * BLOCK),
            payload(3, 7),
            padding(2 * BLOCK - 7),
        ],
        &[1, 2, 3],
    );
    for index in [0, 1, 3, 4, 5] {
        disk.write(index * BLOCK, &[1; SIZE]).expect("block");
    }
    disk.clear(2)
        .expect("failed hash retains physical coverage");
    disk.write(6 * BLOCK, b"partial").expect("padding omitted");
    let next = choice(&disk.manifest, &[2, 3]);
    let before = disk.writer.writes.len();
    disk.begin_reselection(&next).expect("fenced");
    for piece in 0..4 {
        assert_eq!(disk.next_candidate(piece), Some(piece));
    }
    assert_eq!(disk.next_candidate(4), None);
    assert!(!disk.stage_verified(0, &next).expect("no new selection"));
    assert!(!disk.stage_verified(1, &next).expect("missing first block"));
    // No native have(2), so the owner never stages that physical candidate.
    assert!(
        disk.stage_verified(3, &next)
            .expect("all non-padding bytes")
    );
    assert_eq!(disk.writer.writes.len(), before);
    assert!(disk.writer.reads.is_empty());
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    for piece in [0, 1, 2, 4, u32::MAX] {
        assert_eq!(disk.read_staged(piece), Err(StoreFailure::Unauthorized));
    }
    assert!(disk.writer.reads.is_empty());
    let bytes = disk.read_staged(3).expect("one candidate");
    assert_eq!(&bytes[..7], b"partial");
    assert!(bytes[7..].iter().all(|byte| *byte == 0));
    assert_eq!(bytes.len(), 2 * SIZE);
    assert_eq!(disk.writer.reads, [(File::Payload(3), 0, 7)]);
    denied(&mut disk, 0, 1, StoreFailure::Unauthorized);
    denied(&mut disk, 4 * BLOCK, 1, StoreFailure::Unavailable);
    disk.close().expect("close");
}

#[test]
fn sparse_candidate_search_crosses_bit_word_and_page_boundaries_without_aliases() {
    let count = MAX_PIECES as u32;
    let mut disk = installed(
        BLOCK,
        &[payload(1, MAX_PIECES * BLOCK - 1), payload(2, 1)],
        &[1],
    );
    let pages = 64 * 512;
    let candidates = [0, 1, 63, 64, 65, pages - 1, pages, count - 1];
    for piece in candidates {
        disk.write(u64::from(piece) * BLOCK, &[2; SIZE])
            .expect("block");
    }
    disk.writer.fail_write = Some(File::Payload(1));
    assert_eq!(
        disk.write(u64::from(pages * 2) * BLOCK, &[9; SIZE]),
        Err(StoreFailure::OutcomeUnknown)
    );
    disk.writer.fail_write = None;
    let mut from = 0;
    for piece in candidates {
        assert_eq!(disk.next_candidate(from), Some(piece));
        assert_eq!(disk.next_candidate(piece), Some(piece));
        from = piece + 1;
    }
    assert_eq!(disk.next_candidate(count), None);
    assert_eq!(disk.next_candidate(u32::MAX), None);
    let next = choice(&disk.manifest, &[1, 2]);
    disk.begin_reselection(&next).expect("fenced");
    for piece in candidates {
        assert!(disk.stage_verified(piece, &next).expect("have"));
    }
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    for piece in candidates {
        assert_eq!(disk.next_staged(), Some(piece));
        assert_eq!(disk.read_staged(piece).expect("saved piece"), [2; SIZE]);
    }
    assert_eq!(disk.next_staged(), None);
    disk.close().expect("close");
}

#[test]
fn the_last_four_mebibyte_piece_moves_at_its_absolute_four_tebibyte_boundary() {
    let width = 4 << 20;
    let total = 4 << 40;
    let last = total - width;
    let index = (total / width - 1) as u32;
    let mut disk = installed(width, &[payload(1, total - 1), payload(2, 1)], &[1]);
    for offset in (last..total).step_by(SIZE) {
        disk.write(offset, &[6; SIZE]).expect("last piece");
    }
    assert_eq!(disk.next_candidate(0), Some(index));
    let next = choice(&disk.manifest, &[2]);
    disk.begin_reselection(&next).expect("fence");
    assert!(disk.stage_verified(index, &next).expect("have"));
    let (target, offset, bytes) = disk.writer.writes.last().expect("copied extent");
    assert_eq!((*target, *offset), (File::Boundary, last));
    assert_eq!(bytes.len(), width as usize - 1);
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    assert_eq!(disk.next_staged(), Some(index));
    let bytes = disk.read_staged(index).expect("last four MiB");
    assert_eq!(bytes.len(), width as usize);
    assert!(bytes.iter().all(|&byte| byte == 6));
    assert_eq!(disk.next_staged(), None);
    denied(&mut disk, total - 1, 1, StoreFailure::Unavailable);
    disk.close().expect("close");
}

#[test]
fn a_large_retiring_extent_copies_in_bounded_chunks_at_absolute_offsets() {
    let chunk = 4 << 20;
    let width = chunk + 3;
    let entries = [payload(1, width * 2 - 1), payload(2, 1)];
    let mut disk = installed(width, &entries, &[1]);
    let mut bytes = vec![2; width as usize];
    bytes[chunk as usize..].copy_from_slice(b"xyz");
    disk.write(width, &bytes).expect("odd middle piece");
    let next = choice(&disk.manifest, &[2]);
    let writes = disk.writer.writes.len();
    disk.begin_reselection(&next).expect("fence");
    assert!(disk.stage_verified(1, &next).expect("copy"));
    assert_eq!(
        disk.writer.reads,
        [
            (File::Payload(1), width, chunk as usize),
            (File::Payload(1), width + chunk, 2),
        ]
    );
    assert_eq!(disk.writer.writes.len(), writes + 2);
    let (target, offset, data) = &disk.writer.writes[writes];
    assert_eq!((*target, *offset), (File::Boundary, width));
    assert_eq!(data, &bytes[..chunk as usize]);
    assert_eq!(
        disk.writer.writes[writes + 1],
        (File::Boundary, width + chunk, b"xy".to_vec())
    );
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("exchange");
    assert_eq!(disk.read_staged(1).expect("reassemble"), bytes);
    disk.close().expect("close");
}
