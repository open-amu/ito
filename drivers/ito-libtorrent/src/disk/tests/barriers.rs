//! A failed transfer cannot reuse the previous block. A successful write,
//! even if later rejected by the hash, must not authorize a new selection.

use std::sync::atomic::Ordering;

use super::*;
use ito_ports::files::ClosedGroup;

#[test]
fn default_retirement_detaches_before_close_and_preserves_the_first_error() {
    for (fail_detach, fail_flush, expected) in [
        (false, false, Ok(ClosedGroup::Verified)),
        (false, true, Err(StoreFailure::OutcomeUnknown)),
        (true, false, Err(StoreFailure::Unavailable)),
        (true, true, Err(StoreFailure::Unavailable)),
    ] {
        let mut disk = installed(BLOCK, &[payload(1, 2)], &[1]);
        disk.writer.fail_detach = fail_detach;
        disk.writer.fail_flush = fail_flush;
        let pins = disk.writer.installed.as_ref().expect("pins").closed.clone();
        let detached = disk.writer.detached_before_close.clone();
        let closed = disk.writer.closed.clone();
        assert_eq!(disk.close(), expected);
        assert!(pins.load(Ordering::SeqCst));
        assert!(detached.load(Ordering::SeqCst));
        assert!(closed.load(Ordering::SeqCst));
    }
}

#[test]
fn replacement_is_atomic_before_writes_and_a_stale_or_wrong_group_never_receives_data() {
    let manifest = layout(BLOCK, &[payload(3, 3), payload(1, 2)]);
    let first = choice(&manifest, &[1]);
    let second = choice(&manifest, &[3]);
    let mut disk = ManagedDisk::new(Writer::new(), &manifest, EDGE).expect("disk");
    assert_eq!(disk.base_count(), 2);
    assert!(!disk.has_payloads());
    assert_eq!(disk.write(0, b"abcde"), Err(StoreFailure::Unauthorized));
    denied(&mut disk, 0, 5, StoreFailure::Unauthorized);
    let first_pins = Pins::for_selection(&first);
    let first_closed = first_pins.closed.clone();
    disk.install(&first, first_pins).expect("first");

    let wrong = Pins::for_selection(&first);
    let discarded = wrong.closed.clone();
    assert_eq!(
        disk.install(&second, wrong),
        Err(StoreFailure::Unauthorized)
    );
    assert!(discarded.load(Ordering::SeqCst));
    let changed = choice(&layout(BLOCK, &[payload(3, 2), payload(1, 3)]), &[3]);
    let stale = Pins::for_selection(&changed);
    let rejected = stale.closed.clone();
    assert_eq!(
        disk.install(&changed, stale),
        Err(StoreFailure::InvalidPlan)
    );
    assert!(rejected.load(Ordering::SeqCst));
    assert!(!first_closed.load(Ordering::SeqCst));

    let next = Pins::for_selection(&second);
    let next_closed = next.closed.clone();
    disk.install(&second, next)
        .expect("replace before transfer");
    assert!(first_closed.load(Ordering::SeqCst));
    assert!(!disk.has_data());
    disk.write(0, b"abcde").expect("write");
    assert!(disk.has_data());
    assert_eq!(
        disk.writer.writes,
        [
            (File::Payload(3), 0, b"abc".to_vec()),
            (File::Boundary, 3, b"de".to_vec()),
        ]
    );
    assert_eq!(
        disk.install(&first, Pins::for_selection(&first)),
        Err(StoreFailure::Unauthorized)
    );
    assert!(!next_closed.load(Ordering::SeqCst));
    let mut data = [0; 5];
    disk.read(0, &mut data).expect("old mapping still in force");
    assert_eq!(&data, b"abcde");
    disk.detach().expect("withdraw");
    assert!(next_closed.load(Ordering::SeqCst));
    assert!(disk.has_data());
    assert!(!disk.has_payloads());
    denied(&mut disk, 0, 5, StoreFailure::Unauthorized);
    assert_eq!(
        disk.install(&first, Pins::for_selection(&first)),
        Err(StoreFailure::Unauthorized)
    );
    disk.close().expect("release");
}

#[test]
fn a_failed_installation_withdraws_both_groups_and_keeps_the_barrier_closed() {
    let mut disk = installed(BLOCK, &[payload(1, 5), payload(2, 1)], &[1]);
    let prior = disk.writer.installed.as_ref().expect("pins").closed.clone();
    let second = choice(&disk.manifest, &[2]);
    let pins = Pins::for_selection(&second);
    let next = pins.closed.clone();
    disk.writer.fail_install = true;
    assert_eq!(disk.install(&second, pins), Err(StoreFailure::Unauthorized));
    assert!(prior.load(Ordering::SeqCst));
    assert!(next.load(Ordering::SeqCst));
    assert!(!disk.has_payloads());
    denied(&mut disk, 0, 6, StoreFailure::Unauthorized);
    assert_eq!(disk.write(0, b"abcdef"), Err(StoreFailure::Unauthorized));
    assert!(disk.writer.writes.is_empty());
    disk.close().expect("release");
}

#[test]
fn a_v2_retry_can_rehash_untouched_blocks_but_cannot_read_a_torn_overwrite_or_a_hole() {
    let mut disk = installed(
        3 * BLOCK,
        &[payload(1, BLOCK + 2), payload(2, 2 * BLOCK - 2)],
        &[1],
    );
    let mut first = vec![1; SIZE];
    let second = vec![2; SIZE];
    disk.write(0, &first).expect("first");
    disk.write(BLOCK, &second).expect("second");
    disk.clear(0).expect("hash failure barrier");
    denied(&mut disk, 2 * BLOCK, 1, StoreFailure::Unavailable);
    disk.writer.fail_write = Some(File::Boundary);
    assert_eq!(disk.write(BLOCK, &first), Err(StoreFailure::OutcomeUnknown));
    assert_eq!(
        disk.writer.writes.last(),
        Some(&(File::Boundary, BLOCK + 2, vec![1]))
    );
    disk.clear(0).expect("await failed write");
    for offset in [BLOCK, BLOCK + 2, 2 * BLOCK - 1] {
        denied(&mut disk, offset, 1, StoreFailure::Unavailable);
    }
    denied(&mut disk, BLOCK - 1, 2, StoreFailure::Unavailable);
    disk.writer.fail_write = None;
    disk.write(BLOCK, &second)
        .expect("retry only the bad block");
    first.fill(0);
    disk.read(0, &mut first).expect("first still present");
    assert!(first.iter().all(|&byte| byte == 1));
    disk.read(BLOCK, &mut first).expect("second reassembled");
    assert_eq!(first, second);
    denied(&mut disk, 2 * BLOCK, 1, StoreFailure::Unavailable);
    disk.write(2 * BLOCK, &second).expect("last");
    disk.read(2 * BLOCK, &mut first).expect("last readable");
    assert_eq!(first, second);
    disk.close().expect("release");
}

#[test]
fn even_the_first_failed_write_fences_reselection_and_cannot_be_read_back() {
    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1]);
    disk.writer.fail_write = Some(File::Payload(1));
    assert_eq!(disk.write(0, b"abcdef"), Err(StoreFailure::OutcomeUnknown));
    assert_eq!(disk.writer.writes, [(File::Payload(1), 0, vec![b'a'])]);
    assert!(disk.has_data());
    denied(&mut disk, 0, 1, StoreFailure::Unavailable);
    let next = choice(&disk.manifest, &[2]);
    assert_eq!(
        disk.install(&next, Pins::for_selection(&next)),
        Err(StoreFailure::Unauthorized)
    );
    disk.close().expect("release");
}

#[test]
fn failures_clear_all_read_output_and_close_releases_every_group_after_a_flush_error() {
    let mut disk = installed(
        BLOCK,
        &[payload(1, 2), payload(2, 2), payload(3, 2)],
        &[1, 3],
    );
    disk.write(0, b"abcdef").expect("write");
    for file in [File::Payload(1), File::Boundary, File::Payload(3)] {
        disk.writer.fail_read = Some(file);
        let mut bytes = [0xad; 6];
        assert_eq!(disk.read(0, &mut bytes), Err(StoreFailure::Unavailable));
        assert_eq!(bytes, [0; 6]);
        assert_eq!(disk.writer.reads.last().expect("failed slice").0, file);
    }
    disk.writer.fail_read = None;
    disk.sync_pins().expect("native flush");
    disk.flush().expect("successful flush");
    disk.writer.fail_flush = true;
    assert_eq!(disk.sync_pins(), Err(StoreFailure::OutcomeUnknown));
    assert_eq!(disk.flush(), Err(StoreFailure::OutcomeUnknown));
    assert_eq!(disk.writer.flushes, 4);
    assert!(disk.has_payloads());
    let pinned = disk.writer.installed.as_ref().expect("pins").closed.clone();
    let base = disk.writer.closed.clone();
    assert_eq!(disk.close(), Err(StoreFailure::OutcomeUnknown));
    assert!(pinned.load(Ordering::SeqCst));
    assert!(base.load(Ordering::SeqCst));
}
