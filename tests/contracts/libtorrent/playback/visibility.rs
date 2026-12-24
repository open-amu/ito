//! Physical coverage, historical possession and stale alerts independently
//! fail to prove that a complete verified piece is available to the host.

use super::*;
use ito_ports::files::FileStore;
use std::fs;

#[test]
fn a_read_waits_for_hash_acceptance_and_returns_the_exact_short_final_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let read = request(&t, task.confirmed_selection().expect("choice"), 1, 1);
    issue(&t, read);
    t.driver
        .submit_piece(&task, 1, b"damaged".to_vec())
        .expect("bad input");
    assert_eq!(t.settle().piece, PieceState::Rejected);
    assert_eq!(t.driver.have(t.binding, 1), Ok(false));
    assert_eq!(t.driver.poll_piece(read), Ok(None));
    t.driver
        .submit_piece(&task, 1, b"aaatail".to_vec())
        .expect("retry");
    assert_eq!(receive(&t, read), b"aaatail");
    assert_eq!(t.driver.have(t.binding, 1), Ok(true));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn v2_and_hybrid_reads_return_the_complete_logical_piece_with_verified_zero_padding() {
    for (format, sha1) in [(formats::Format::V2, 0), (formats::Format::Hybrid, 1)] {
        let t = formats::trial(format);
        let task = t.confirm(&[file(1)]);
        let read = request(&t, task.confirmed_selection().expect("choice"), 1, 0);
        t.driver
            .submit_piece(&task, 0, formats::first_piece())
            .expect("two leaves");
        assert_eq!(t.settle().piece, PieceState::Idle);
        let before = t.driver.disk_stats(t.binding).expect("enable counters");
        assert_eq!(before.v2_leaf_hashes, 0);
        issue(&t, read);
        assert_eq!(receive(&t, read), formats::first_piece());
        let after = t.driver.disk_stats(t.binding).expect("read counters");
        assert_eq!(after.v1_hashes, sha1);
        assert_eq!(after.v2_leaf_hashes, 2);
        assert_eq!(after.v2_proof_hashes, 1);
        // Both blocks share one request unless the worker took the first
        // before libtorrent queued the second.
        assert!((1..=2).contains(&after.read_requests));
        assert_eq!(t.driver.disk_stats(t.binding), Ok(after));
        assert_eq!(t.snapshot(), task);
        t.driver.close().expect("retire");
    }
}

#[test]
fn changing_a_v2_selection_rebuilds_read_proof_and_discards_the_unclaimed_old_reply() {
    let t = formats::trial(formats::Format::V2);
    let initial = t.choose(&[file(1)]);
    let task = t.accept(2, initial.clone());
    t.driver
        .submit_piece(&task, 0, formats::first_piece())
        .expect("two leaves");
    assert_eq!(t.settle().piece, PieceState::Idle);
    let old = request(&t, initial.key(), 1, 0);
    issue(&t, old);
    t.settle();
    reselection::pause(&t, 3);
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::StalePlan));
    let next = reselection::replace(&t, 4, &initial, &[file(1), file(3)]);
    let resumed = t.snapshot();
    let current = request(&t, next.key(), 2, 0);
    issue(&t, current);
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::Unauthorized));
    assert_eq!(receive(&t, current), formats::first_piece());
    assert_eq!(t.snapshot(), resumed);
    t.driver.close().expect("retire");
}

fn denied_after_edit(t: &Trial, task: &Task, expected: StoreFailure) {
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    let read = request(t, task.confirmed_selection().expect("choice"), 1, 0);
    issue(t, read);
    let failure = wait(|| match t.driver.poll_piece(read) {
        Err(error) => Some(error),
        Ok(None) => None,
        Ok(Some(_)) => panic!("corrupted piece delivered"),
    });
    assert_eq!(failure, expected);
    assert_eq!(t.snapshot(), *task);
}

#[test]
fn a_modified_partial_v2_leaf_cannot_be_hidden_by_valid_padding_or_a_previous_hash() {
    let t = formats::trial(formats::Format::V2);
    let task = t.confirm(&[file(1)]);
    t.driver
        .submit_piece(&task, 0, formats::first_piece())
        .expect("two leaves");
    assert_eq!(t.settle().piece, PieceState::Idle);
    let base = t
        .host
        .store
        .manifest(t.host.history, task.execution().task)
        .expect("base");
    let payload = fs::read_dir(t.dir.path().join(base.name()))
        .expect("container")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("v2 payload");
    let mut bytes = fs::read(&payload).expect("real leaves only");
    assert_eq!(bytes.len(), 16_387);
    bytes[16_386] ^= 1;
    fs::write(payload, bytes).expect("modify partial leaf");
    denied_after_edit(&t, &task, recheck::REQUIRED);
    recheck::repair(&t, &t.choose(&[file(1)]), formats::first_piece());
    t.driver.close().expect("retire");
}

#[test]
fn a_lost_read_stays_invalid_after_the_background_pump_recovers_priorities() {
    let t = Trial::new(pieces::metadata(), 1);
    let task = t.confirm(&[file(2)]);
    let before = t.settle().loss_epoch;
    let key = task.confirmed_selection().expect("installed");
    let lost = request(&t, key, 1, 0);
    issue(&t, lost);
    for _ in 0..64 {
        t.driver.post_stats(t.binding).expect("fill tiny queue");
    }
    assert!(t.settle().loss_epoch > before);
    assert_eq!(t.driver.poll_piece(lost), Err(StoreFailure::Unavailable));
    assert_eq!(
        t.driver.request_piece(lost, 0),
        Err(StoreFailure::Unavailable)
    );
    let next = request(&t, key, 2, 0);
    issue(&t, next);
    assert_eq!(t.driver.poll_piece(next), Ok(None));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn a_torn_or_modified_neighbor_cannot_be_read_using_an_earlier_picker_result() {
    for bytes in [b"BAD".as_slice(), b""] {
        let t = Trial::new(pieces::metadata(), 64);
        let task = t.confirm(&[file(2)]);
        t.driver
            .submit_piece(&task, 0, pieces::first())
            .expect("write");
        assert_eq!(t.settle().piece, PieceState::Idle);
        let base = t
            .host
            .store
            .manifest(t.host.history, task.execution().task)
            .expect("group");
        fs::write(t.dir.path().join(base.name()).join("edge"), bytes).expect("external edit");
        if bytes.is_empty() {
            // Short disk I/O still retires a broken storage path.
            denied_after_edit(&t, &task, StoreFailure::Unavailable);
        } else {
            denied_after_edit(&t, &task, recheck::REQUIRED);
            recheck::repair(&t, &t.choose(&[file(2)]), pieces::first());
        }
        t.driver.close().expect("retire");
    }
}

#[test]
fn simultaneous_piece_replies_can_be_consumed_in_reverse_order_without_crossing_buffers() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let key = task.confirmed_selection().expect("choice");
    for (index, bytes) in [(1, b"aaatail".to_vec()), (0, pieces::first())] {
        t.driver.submit_piece(&task, index, bytes).expect("supply");
        assert_eq!(t.settle().piece, PieceState::Idle);
    }
    let first = request(&t, key, 1, 0);
    let last = request(&t, key, 2, 1);
    issue(&t, first);
    issue(&t, last);
    assert_eq!(receive(&t, last), b"aaatail");
    t.driver
        .request_piece(first, 17)
        .expect("update a held reply");
    assert_eq!(receive(&t, first), pieces::first());
    assert_eq!(t.driver.poll_piece(last), Err(StoreFailure::StalePlan));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}
