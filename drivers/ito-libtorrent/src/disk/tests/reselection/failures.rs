//! A stale mapping, a partial boundary copy or a failed pin exchange cannot
//! authorize either an ordinary read or a subsequent replay of stale bytes.

use super::*;
use writer::Root;

fn example() -> (ManagedDisk<Writer>, Selection) {
    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1]);
    disk.write(0, b"abcdef").expect("first block");
    let next = choice(&disk.manifest, &[2]);
    (disk, next)
}

#[test]
fn a_missing_root_during_recheck_preserves_the_candidate_until_it_can_be_read() {
    let (mut disk, next) = example();
    disk.begin_reselection(&next).expect("fenced");
    assert!(disk.stage_verified(0, &next).expect("saved"));
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    disk.writer.fail_read = Some(File::Boundary);
    disk.writer.root = Root::Missing;
    assert_eq!(disk.try_read_staged(0), Ok(std::task::Poll::Pending));
    assert_eq!(disk.next_staged(), Some(0));
    assert_eq!(disk.write(0, b"unsafe"), Err(StoreFailure::Unauthorized));
    disk.writer.fail_read = None;
    disk.writer.root = Root::Available;
    assert_eq!(disk.read_staged(0).expect("original bytes"), b"abcdef");
    assert_eq!(disk.next_staged(), None);
    denied(&mut disk, 0, 6, StoreFailure::Unavailable);
    disk.close().expect("close");
}

#[test]
fn a_busy_read_after_reset_keeps_the_candidate_fenced_for_the_next_turn() {
    let (mut disk, next) = example();
    disk.begin_reselection(&next).expect("fenced");
    assert!(disk.stage_verified(0, &next).expect("saved"));
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    let writes = disk.writer.writes.len();
    disk.writer.busy_stamp = Some(File::Boundary);
    for _ in 0..2 {
        assert_eq!(disk.try_read_staged(0), Ok(std::task::Poll::Pending));
        assert_eq!(disk.next_staged(), Some(0));
        assert_eq!(disk.write(0, b"unsafe"), Err(StoreFailure::Unauthorized));
    }
    disk.writer.busy_stamp = None;
    assert_eq!(disk.read_staged(0).expect("original bytes"), b"abcdef");
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.writer.writes.len(), writes);
    assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
    disk.close().expect("close");
}

#[test]
fn a_root_returning_between_read_and_audit_can_supply_the_same_piece_once() {
    let (mut disk, next) = example();
    disk.begin_reselection(&next).expect("fenced");
    let before = disk.writer.writes.len();
    disk.writer.root = Root::Returning;
    assert_eq!(disk.stage_verified(0, &next), Ok(true));
    assert_eq!(disk.writer.writes.len(), before + 1);
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    disk.writer.root = Root::Returning;
    assert_eq!(disk.read_staged(0).expect("recovered"), b"abcdef");
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.writer.writes.len(), before + 1);
    disk.close().expect("close");
}

#[test]
fn only_the_exact_fenced_choice_accepts_staging_or_replacement() {
    let (mut disk, next) = example();
    let changed = choice(&layout(BLOCK, &[payload(1, 3), payload(2, 3)]), &[2]);
    let other = choice(&disk.manifest, &[1, 2]);
    let pins = Pins::for_selection(&next);
    let closed = pins.closed.clone();
    assert_eq!(
        disk.cancel_reselection(&next),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        disk.stage_verified(0, &next),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.reinstall(&next, pins), Err(StoreFailure::Unauthorized));
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(
        disk.begin_reselection(&changed),
        Err(StoreFailure::InvalidPlan)
    );
    let mut original = [0; 6];
    disk.read(0, &mut original).expect("unchanged mapping");
    assert_eq!(&original, b"abcdef");
    disk.begin_reselection(&next).expect("fenced");
    assert_eq!(
        disk.begin_reselection(&other),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.stage_verified(1, &next), Err(StoreFailure::OutOfRange));
    for wrong in [changed, other] {
        assert_eq!(
            disk.cancel_reselection(&wrong),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(
            disk.stage_verified(0, &wrong),
            Err(StoreFailure::Unauthorized)
        );
        let pins = Pins::for_selection(&wrong);
        let closed = pins.closed.clone();
        assert_eq!(
            disk.reinstall(&wrong, pins),
            Err(StoreFailure::Unauthorized)
        );
        assert!(closed.load(Ordering::SeqCst));
    }
    assert!(disk.stage_verified(0, &next).expect("have"));
    let writes = disk.writer.writes.len();
    assert_eq!(
        disk.stage_verified(0, &next),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(disk.writer.writes.len(), writes);
    let pins = Pins::for_selection(&choice(&disk.manifest, &[1]));
    let discarded = pins.closed.clone();
    assert_eq!(disk.reinstall(&next, pins), Err(StoreFailure::Unauthorized));
    assert!(discarded.load(Ordering::SeqCst));
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    assert_eq!(
        disk.cancel_reselection(&next),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.next_staged(), Some(0));
    assert_eq!(
        disk.begin_reselection(&next),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        disk.install(&next, Pins::for_selection(&next)),
        Err(StoreFailure::Unauthorized)
    );
    disk.detach().expect("revoke");
    assert_eq!(
        disk.cancel_reselection(&next),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
    assert_eq!(
        disk.begin_reselection(&next),
        Err(StoreFailure::Unauthorized)
    );
    disk.close().expect("close");
}

#[test]
fn cancelling_after_a_partial_copy_keeps_the_old_routes_and_discards_every_candidate() {
    for error in [StoreFailure::Unavailable, StoreFailure::OutcomeUnknown] {
        let mut disk = installed(
            BLOCK,
            &[payload(1, 2), payload(2, BLOCK), payload(3, 4)],
            &[2],
        );
        let old = disk.writer.installed.as_ref().expect("pins").closed.clone();
        let mut first = [b'a'; SIZE];
        first[..2].copy_from_slice(b"XY");
        disk.write(0, &first).expect("first");
        disk.write(BLOCK, b"bbtail").expect("last");
        let next = choice(&disk.manifest, &[1, 3]);
        disk.begin_reselection(&next).expect("fenced");
        assert!(disk.stage_verified(0, &next).expect("saved before fault"));
        if error == StoreFailure::Unavailable {
            disk.writer.fail_read = Some(File::Payload(2));
        } else {
            disk.writer.fail_write = Some(File::Boundary);
        }
        assert_eq!(disk.stage_verified(1, &next), Err(error));
        disk.cancel_reselection(&next).expect("picker still intact");
        assert!(!old.load(Ordering::SeqCst));
        disk.writer.fail_read = None;
        disk.writer.fail_write = None;
        let mut block = [0; SIZE];
        disk.read(0, &mut block).expect("old first piece");
        assert_eq!(block, first);
        let mut tail = [0; 6];
        disk.read(BLOCK, &mut tail).expect("old last piece");
        assert_eq!(&tail, b"bbtail");
        assert_eq!(
            &disk.writer.reads[disk.writer.reads.len() - 4..],
            [
                (File::Boundary, 0, 2),
                (File::Payload(2), 0, SIZE - 2),
                (File::Payload(2), BLOCK - 2, 2),
                (File::Boundary, BLOCK + 2, 4),
            ]
        );

        // A later switch may have a different set of native hash proofs.
        disk.begin_reselection(&next).expect("retry");
        assert!(disk.stage_verified(1, &next).expect("only the last piece"));
        disk.reinstall(&next, Pins::for_selection(&next))
            .expect("swap");
        assert!(old.load(Ordering::SeqCst));
        assert_eq!(disk.next_staged(), Some(1));
        assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
        assert_eq!(disk.read_staged(1).expect("fresh candidate"), b"bbtail");
        disk.close().expect("close");
    }
}

#[test]
fn a_busy_stamp_during_staging_preserves_the_old_routes_without_another_audit() {
    let (mut disk, next) = example();
    let old = disk.writer.installed.as_ref().expect("pins").closed.clone();
    disk.begin_reselection(&next).expect("fenced");
    disk.writer.busy_stamp = Some(File::Payload(1));
    assert_eq!(disk.stage_verified(0, &next), Err(StoreFailure::Busy));

    // The stamp is still busy. Repeating the audit would fail again.
    assert_eq!(disk.cancel_reselection(&next), Ok(()));
    assert_eq!(disk.writer.flushes, 0);
    assert!(!old.load(Ordering::SeqCst));
    assert_eq!(disk.next_staged(), None);
    disk.writer.busy_stamp = None;
    let mut bytes = [0; 6];
    disk.read(0, &mut bytes).expect("previous coverage");
    assert_eq!(&bytes, b"abcdef");
    disk.write(0, b"123456").expect("original pins");
    disk.read(0, &mut bytes).expect("updated block");
    assert_eq!(&bytes, b"123456");
    disk.close().expect("close");
    assert!(old.load(Ordering::SeqCst));
}

#[test]
fn a_failed_read_or_torn_copy_never_creates_a_replay_candidate() {
    for error in [StoreFailure::Unavailable, StoreFailure::OutcomeUnknown] {
        let (mut disk, next) = example();
        disk.begin_reselection(&next).expect("fenced");
        let before = disk.writer.writes.len();
        if error == StoreFailure::Unavailable {
            disk.writer.fail_read = Some(File::Payload(1));
        } else {
            disk.writer.fail_write = Some(File::Boundary);
        }
        assert_eq!(disk.stage_verified(0, &next), Err(error));
        if error == StoreFailure::Unavailable {
            assert_eq!(disk.writer.writes.len(), before);
        } else {
            assert_eq!(
                &disk.writer.writes[before..],
                [(File::Boundary, 0, b"a".to_vec())]
            );
        }
        disk.reinstall(&next, Pins::for_selection(&next))
            .expect("swap");
        assert_eq!(disk.next_staged(), None);
        assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
        denied(&mut disk, 0, 6, StoreFailure::Unavailable);
        disk.close().expect("close");
    }
}

#[test]
fn failed_exchange_closes_both_groups_and_invalidates_the_staged_bitmap() {
    let (mut disk, next) = example();
    let first = disk.writer.installed.as_ref().expect("pins").closed.clone();
    let pins = Pins::for_selection(&next);
    let second = pins.closed.clone();
    disk.begin_reselection(&next).expect("fenced");
    assert!(disk.stage_verified(0, &next).expect("first piece"));
    disk.writer.fail_install = true;
    assert_eq!(disk.reinstall(&next, pins), Err(StoreFailure::Unauthorized));
    assert!(first.load(Ordering::SeqCst));
    assert!(second.load(Ordering::SeqCst));
    assert!(!disk.has_payloads());
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.read_staged(0), Err(StoreFailure::Unauthorized));
    denied(&mut disk, 0, 6, StoreFailure::Unauthorized);
    assert_eq!(disk.write(0, b"abcdef"), Err(StoreFailure::Unauthorized));
    disk.close().expect("close");
}

#[test]
fn a_failed_replay_read_consumes_only_the_attempted_piece_and_exposes_no_bytes() {
    let mut disk = installed(BLOCK, &[payload(1, BLOCK + 2), payload(2, 4)], &[1]);
    disk.write(0, &[1; SIZE]).expect("piece");
    disk.write(BLOCK, b"abcdef").expect("tail");
    let next = choice(&disk.manifest, &[1, 2]);
    disk.begin_reselection(&next).expect("fenced");
    for index in 0..2 {
        assert!(disk.stage_verified(index, &next).expect("have"));
    }
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("swap");
    disk.writer.fail_read = Some(File::Boundary);
    assert_eq!(disk.read_staged(1), Err(StoreFailure::Unavailable));
    assert_eq!(
        disk.writer.reads,
        [(File::Payload(1), BLOCK, 2), (File::Boundary, BLOCK + 2, 4)]
    );
    assert_eq!(disk.read_staged(1), Err(StoreFailure::Unauthorized));
    assert_eq!(disk.next_staged(), Some(0));
    assert_eq!(disk.read_staged(0).expect("other piece"), [1; SIZE]);
    denied(&mut disk, BLOCK, 6, StoreFailure::Unavailable);
    disk.close().expect("close");
}
