//! A short path change must preserve the staged bytes. A permanent
//! change cannot delay every piece in a large selection.

use super::*;
use std::task::Poll;

fn staged_pair() -> ManagedDisk<Writer> {
    let mut disk = installed(BLOCK, &[payload(1, BLOCK * 2)], &[1]);
    disk.write(0, &[1; SIZE]).expect("first piece");
    disk.write(BLOCK, &[2; SIZE]).expect("second piece");
    let next = choice(&disk.manifest, &[1]);
    disk.begin_reselection(&next).expect("fenced");
    for index in 0..2 {
        assert!(disk.stage_verified(index, &next).expect("saved"));
    }
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("new picker");
    disk.writer.denied_read = Some(File::Payload(1));
    disk
}

#[test]
fn a_retained_piece_rechecks_only_its_boundary_and_payload_pins_on_every_attempt() {
    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1, 2]);
    disk.write(0, b"abcdef").expect("original piece");
    let next = choice(&disk.manifest, &[2]);
    disk.begin_reselection(&next).expect("fenced");
    assert!(disk.stage_verified(0, &next).expect("copy boundary"));
    assert!(disk.writer.invalidated.is_empty());
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("new picker");
    let writes = disk.writer.writes.len();
    disk.writer.denied_read = Some(File::Payload(2));
    assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
    assert_eq!(disk.writer.invalidated, [File::Boundary, File::Payload(2)]);
    disk.writer.invalidated.clear();
    disk.writer.denied_read = None;
    assert_eq!(disk.read_staged(0).expect("retry"), b"abcdef");
    assert_eq!(disk.writer.invalidated, [File::Boundary, File::Payload(2)]);
    assert_eq!(disk.writer.writes.len(), writes);
    assert_eq!(disk.next_staged(), None);
    disk.close().expect("close");
}

#[test]
fn a_returning_path_preserves_both_candidates_until_their_own_rechecks() {
    let mut disk = staged_pair();
    let writes = disk.writer.writes.len();
    for _ in 0..5 {
        assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
        assert_eq!(disk.next_staged(), Some(0));
        for offset in [0, BLOCK] {
            assert_eq!(
                disk.write(offset, &[3; SIZE]),
                Err(StoreFailure::Unauthorized)
            );
            denied(&mut disk, offset, SIZE, StoreFailure::Unavailable);
        }
    }
    disk.writer.denied_read = None;
    assert_eq!(disk.read_staged(0).expect("first"), [1; SIZE]);
    assert_eq!(disk.next_staged(), Some(1));
    assert_eq!(disk.read_staged(1).expect("second"), [2; SIZE]);
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.writer.writes.len(), writes);
    for offset in [0, BLOCK] {
        denied(&mut disk, offset, SIZE, StoreFailure::Unavailable);
    }
    disk.close().expect("close");
}

#[test]
fn a_foreign_root_keeps_both_candidates_and_the_entire_member_retry_allowance() {
    let mut disk = staged_pair();
    disk.writer.root = writer::Root::Foreign;
    assert!(disk.is_lease_pending());
    for _ in 0..9 {
        assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
        assert_eq!(disk.next_staged(), Some(0));
    }
    disk.writer.root = writer::Root::Available;
    assert!(!disk.is_lease_pending());
    for _ in 0..7 {
        assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
    }
    disk.writer.denied_read = None;
    assert_eq!(disk.read_staged(0).expect("first"), [1; SIZE]);
    assert_eq!(disk.read_staged(1).expect("second"), [2; SIZE]);
    assert_eq!(disk.next_staged(), None);
    disk.close().expect("close");
}

#[test]
fn a_foreign_root_before_copying_a_boundary_keeps_the_original_choice_fenced() {
    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1]);
    disk.write(0, b"abcdef").expect("original piece");
    let next = choice(&disk.manifest, &[2]);
    disk.begin_reselection(&next).expect("fenced");
    let written = disk.writer.writes.len();
    disk.writer.root = writer::Root::Foreign;
    disk.writer.denied_read = Some(File::Payload(1));
    assert_eq!(disk.try_stage_verified(0, &next), Ok(Poll::Pending));
    assert_eq!(disk.writer.writes.len(), written);
    assert_eq!(disk.next_staged(), None);
    disk.writer.denied_read = None;
    disk.writer.root = writer::Root::Available;
    assert_eq!(disk.try_stage_verified(0, &next), Ok(Poll::Ready(true)));
    assert_eq!(disk.writer.writes.len(), written + 1);
    disk.reinstall(&next, Pins::for_selection(&next))
        .expect("exchange");
    assert_eq!(disk.read_staged(0).expect("retained"), b"abcdef");
    disk.close().expect("close");
}

#[test]
fn permanent_path_loss_spends_one_retry_budget_for_the_entire_choice() {
    let mut disk = staged_pair();
    let writes = disk.writer.writes.len();
    for _ in 0..7 {
        assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
        assert_eq!(disk.next_staged(), Some(0));
    }
    for index in 0..2 {
        assert_eq!(disk.next_staged(), Some(index));
        assert_eq!(disk.try_read_staged(index), Err(StoreFailure::Unauthorized));
    }
    assert_eq!(disk.next_staged(), None);
    assert_eq!(disk.writer.writes.len(), writes);
    assert_eq!(disk.writer.reads.len(), 9);
    disk.close().expect("close");
}

#[test]
fn a_successful_read_does_not_renew_the_path_retries_for_the_next_piece() {
    let mut disk = staged_pair();
    for _ in 0..5 {
        assert_eq!(disk.try_read_staged(0), Ok(Poll::Pending));
    }
    disk.writer.denied_read = None;
    assert_eq!(disk.read_staged(0).expect("first"), [1; SIZE]);
    disk.writer.denied_read = Some(File::Payload(1));
    for _ in 0..2 {
        assert_eq!(disk.try_read_staged(1), Ok(Poll::Pending));
        assert_eq!(disk.next_staged(), Some(1));
    }
    assert_eq!(disk.try_read_staged(1), Err(StoreFailure::Unauthorized));
    assert_eq!(disk.next_staged(), None);
    denied(&mut disk, BLOCK, SIZE, StoreFailure::Unavailable);
    disk.close().expect("close");
}

#[test]
fn a_denied_copy_before_reset_can_still_restore_the_old_routes() {
    let mut disk = installed(BLOCK, &[payload(1, 2), payload(2, 4)], &[1]);
    disk.write(0, b"abcdef").expect("original piece");
    let next = choice(&disk.manifest, &[2]);
    disk.begin_reselection(&next).expect("fenced");
    let writes = disk.writer.writes.len();
    disk.writer.denied_read = Some(File::Payload(1));
    assert_eq!(
        disk.try_stage_verified(0, &next),
        Err(StoreFailure::Unauthorized)
    );
    disk.cancel_reselection(&next).expect("original picker");
    disk.writer.denied_read = None;
    let mut bytes = [0; 6];
    disk.read(0, &mut bytes).expect("original coverage");
    assert_eq!(&bytes, b"abcdef");
    assert_eq!(disk.writer.writes.len(), writes);
    disk.close().expect("close");
}
