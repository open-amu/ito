//! Distinguish invalid shapes and unsupported sizes before allocation or
//! physical access. High sparse offsets must not alias a lower page.

use std::sync::atomic::Ordering;

use super::*;

fn rejected(writer: Writer, manifest: &FileManifest, boundary: usize, error: StoreFailure) {
    let closed = writer.closed.clone();
    assert_eq!(
        ManagedDisk::new(writer, manifest, boundary).err(),
        Some(error)
    );
    assert!(closed.load(Ordering::SeqCst));
}

#[test]
fn every_v1_piece_width_admits_a_writer_up_to_the_exact_count_and_byte_limits() {
    for length in [1, BLOCK - 1, BLOCK, BLOCK + 1, 3 * BLOCK, MAX_PIECE_LENGTH] {
        let maximum = length.checked_mul(MAX_PIECES).expect("maximum");
        let valid = layout(length, &[payload(1, maximum)]);
        let mut disk = ManagedDisk::new(Writer::new(), &valid, EDGE).expect("exact limit");
        disk.clear(MAX_PIECES - 1).expect("last piece");
        assert_eq!(disk.clear(MAX_PIECES), Err(StoreFailure::OutOfRange));
        assert_eq!(disk.clear(u64::MAX), Err(StoreFailure::OutOfRange));
        assert!(!disk.has_data());
        disk.close().expect("release");
        for bytes in [maximum + 1, u64::MAX] {
            rejected(
                Writer::new(),
                &layout(length, &[payload(1, bytes)]),
                EDGE,
                StoreFailure::OutOfRange,
            );
        }
    }
    for length in [MAX_PIECE_LENGTH + 1, MAX_PIECE_LENGTH + BLOCK] {
        rejected(
            Writer::new(),
            &layout(length, &[payload(1, 1)]),
            EDGE,
            StoreFailure::OutOfRange,
        );
    }
}

#[test]
fn slot_and_group_limits_apply_independently_including_padding_and_empty_files() {
    let mut entries: Vec<_> = (1..=MAX_TARGETS + 1)
        .map(|index| payload(index as u64, 1))
        .collect();
    entries.push(payload(u64::MAX, 0));
    entries.resize(MAX_SLOTS, padding(1));
    let manifest = layout(BLOCK, &entries);
    let mut writer = Writer::new();
    writer.base_count = MAX_TARGETS;
    let mut disk = ManagedDisk::new(writer, &manifest, EDGE).expect("exact slot and base limits");
    let mut selected: Vec<_> = (1..=MAX_TARGETS as u64).collect();
    let exact = choice(&manifest, &selected);
    disk.install(&exact, Pins::for_selection(&exact))
        .expect("exact selection limit");
    selected.push((MAX_TARGETS + 1) as u64);
    let excessive = choice(&manifest, &selected);
    let pins = Pins::for_selection(&excessive);
    let closed = pins.closed.clone();
    assert_eq!(
        disk.install(&excessive, pins),
        Err(StoreFailure::OutOfRange)
    );
    assert!(closed.load(Ordering::SeqCst));
    assert!(disk.has_payloads());
    assert!(!disk.has_data());
    assert_eq!(
        disk.begin_reselection(&excessive),
        Err(StoreFailure::OutOfRange)
    );
    disk.write(0, &[4; MAX_TARGETS + 1])
        .expect("original group");
    let next = choice(&manifest, &selected[1..]);
    disk.begin_reselection(&next)
        .expect("exact reselection limit");
    assert!(disk.stage_verified(0, &next).expect("have"));
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("exact replacement limit");
    let bytes = disk.read_staged(0).expect("candidate");
    assert_eq!(&bytes[..MAX_TARGETS + 1], &[4; MAX_TARGETS + 1]);
    assert!(bytes[MAX_TARGETS + 1..].iter().all(|&byte| byte == 0));
    disk.close().expect("release");

    let mut oversized = Writer::new();
    oversized.base_count = MAX_TARGETS + 1;
    rejected(oversized, &manifest, EDGE, StoreFailure::OutOfRange);
    entries.push(padding(1));
    rejected(
        Writer::new(),
        &layout(BLOCK, &entries),
        EDGE,
        StoreFailure::OutOfRange,
    );
}

#[test]
fn an_unverified_boundary_or_a_preinstalled_selection_cannot_enter_the_disk() {
    let manifest = layout(BLOCK, &[payload(1, BLOCK)]);
    for index in [0, 2, usize::MAX] {
        rejected(Writer::new(), &manifest, index, StoreFailure::Unauthorized);
    }
    let mut writer = Writer::new();
    writer.installed = Some(Pins::for_selection(&choice(&manifest, &[1])));
    rejected(writer, &manifest, EDGE, StoreFailure::Unauthorized);
}

#[test]
fn a_selected_piece_includes_its_neighbors_but_never_grants_access_during_reselection() {
    let entries = [payload(1, BLOCK * 2 - 1), payload(2, 3), payload(3, 1)];
    let mut disk = installed(BLOCK, &entries, &[2]);
    let next = choice(&disk.manifest, &[1]);
    assert_eq!(
        disk.selected_piece_length(0),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.selected_piece_length(1), Ok(SIZE));
    assert_eq!(disk.selected_piece_length(2), Ok(3));
    assert_eq!(disk.selected_piece_length(3), Err(StoreFailure::OutOfRange));
    disk.begin_reselection(&next).expect("change");
    assert_eq!(
        disk.selected_piece_length(1),
        Err(StoreFailure::Unauthorized)
    );
    disk.cancel_reselection(&next).expect("revert");
    assert_eq!(disk.selected_piece_length(1), Ok(SIZE));
    disk.detach().expect("detach");
    assert_eq!(
        disk.selected_piece_length(1),
        Err(StoreFailure::Unauthorized)
    );
    disk.close().expect("release");
}

#[test]
fn malformed_or_cross_piece_requests_leave_prior_coverage_and_bytes_intact() {
    let mut disk = installed(BLOCK, &[payload(1, 2 * BLOCK)], &[1]);
    let bytes = vec![7; SIZE + 1];
    disk.write(0, &bytes[..SIZE]).expect("baseline");
    for (offset, count) in [
        (0, 0),
        (0, SIZE + 1),
        (1, SIZE),
        (BLOCK - 1, 2),
        (2 * BLOCK, 1),
        (u64::MAX, 1),
        (u64::MAX - BLOCK + 1, SIZE),
    ] {
        assert_eq!(
            disk.write(offset, &bytes[..count]),
            Err(StoreFailure::OutOfRange)
        );
        denied(&mut disk, offset, count, StoreFailure::OutOfRange);
    }
    assert_eq!(disk.write(1, &bytes[..1]), Err(StoreFailure::OutOfRange));
    assert_eq!(
        disk.write(0, &bytes[..SIZE - 1]),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(disk.writer.writes.len(), 1);
    let mut saved = vec![0; SIZE];
    disk.read(0, &mut saved).expect("still complete");
    assert_eq!(saved, bytes[..SIZE]);
    disk.close().expect("release");
}

#[test]
fn coverage_keeps_word_page_four_tebibyte_and_maximum_boundaries_distinct() {
    let total = MAX_PIECES * MAX_PIECE_LENGTH;
    let mut disk = installed(MAX_PIECE_LENGTH, &[payload(1, total)], &[1]);
    let page = 512 * 64 * BLOCK;
    let offsets = [
        total - BLOCK,
        0,
        page,
        page - BLOCK,
        64 * BLOCK,
        63 * BLOCK,
        (4 << 40) - BLOCK,
        4 << 40,
    ];
    let mut bytes = vec![0; SIZE];
    for (number, offset) in offsets.into_iter().enumerate() {
        denied(&mut disk, offset, 1, StoreFailure::Unavailable);
        bytes.fill(number as u8 + 1);
        disk.write(offset, &bytes).expect("isolated block");
    }
    for (number, offset) in offsets.into_iter().enumerate() {
        disk.read(offset, &mut bytes).expect("exact block");
        assert!(bytes.iter().all(|&byte| byte == number as u8 + 1));
    }
    denied(
        &mut disk,
        total - 2 * BLOCK,
        SIZE,
        StoreFailure::Unavailable,
    );
    denied(&mut disk, total, 1, StoreFailure::OutOfRange);
    disk.close().expect("release");
}
