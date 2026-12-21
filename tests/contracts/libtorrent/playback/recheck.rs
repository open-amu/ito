//! A bad read revokes one piece. Reuse the durable paused selection path
//! to discard it and rehash healthy candidates before accepting repairs.

use super::*;
use ito_ports::files::FileStore;
use std::fs;

pub(super) const REQUIRED: StoreFailure = StoreFailure::PieceRecheckRequired { piece_index: 0 };

pub(super) fn repair(t: &Trial, initial: &Selection, bytes: Vec<u8>) {
    assert!(t.settle().needs_recheck);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(
        t.driver.submit_piece(&t.snapshot(), 0, bytes.clone()),
        Err(DriverError::Storage(REQUIRED))
    );
    let old = request(t, initial.key(), 1, 0);
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::StalePlan));
    for serial in 3..=12 {
        let again = request(t, initial.key(), serial, 0);
        issue(t, again);
        assert_eq!(t.driver.poll_piece(again), Err(REQUIRED));
    }
    reselection::pause(t, 3);
    assert!(t.settle().needs_recheck);
    let latest = t.snapshot().latest_selection().expect("last accepted");
    let choice = initial.for_recheck(latest).expect("new check");
    assert_eq!(choice.files(), initial.files());
    let current = reselection::install_paused(t, 4, choice);
    assert!(!t.settle().needs_recheck);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::Unauthorized));
    t.driver
        .submit_piece(&t.snapshot(), 0, bytes.clone())
        .expect("repair");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    let repaired = request(t, current.key(), 13, 0);
    issue(t, repaired);
    assert_eq!(receive(t, repaired), bytes);
}

#[test]
fn a_failed_read_allows_other_writes_and_independent_reads_until_a_paused_recheck() {
    let t = Trial::new(pieces::metadata(), 64);
    let initial = t.choose(&[file(2)]);
    let task = t.accept(2, initial.clone());
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("first");
    assert_eq!(t.settle().piece, PieceState::Idle);
    let base = t
        .host
        .store
        .manifest(t.host.history, task.execution().task)
        .expect("claims");
    fs::write(t.dir.path().join(base.name()).join("edge"), b"BAD").expect("external edit");
    assert!(!t.settle().needs_recheck);
    let first = request(&t, initial.key(), 1, 0);
    let last = request(&t, initial.key(), 2, 1);
    issue(&t, first);
    issue(&t, last);
    // No reader has polled either request. The host can already discover
    // damage and keep serving the healthy piece.
    wait(|| {
        t.driver
            .pump(t.binding)
            .expect("health")
            .needs_recheck
            .then_some(())
    });
    wait(|| match t.driver.poll_piece(first) {
        Ok(None) => None,
        result => {
            assert_eq!(result, Err(REQUIRED));
            Some(())
        }
    });
    assert!(t.settle().needs_recheck);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(t.driver.have(t.binding, 1), Ok(false));
    t.driver
        .submit_piece(&task, 1, b"aaatail".to_vec())
        .expect("other piece");
    assert_eq!(receive(&t, last), b"aaatail");
    assert_eq!(t.settle().piece, PieceState::Idle);
    repair(&t, &initial, pieces::first());
    assert_eq!(t.driver.have(t.binding, 1), Ok(true));
    let latest = t.snapshot().confirmed_selection().expect("rechecked");
    let healthy = request(&t, latest, 14, 1);
    issue(&t, healthy);
    assert_eq!(receive(&t, healthy), b"aaatail");
    t.driver.close().expect("retire");
}
