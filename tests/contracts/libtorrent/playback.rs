//! Exercise the whole-piece boundary before the host clips it for a reader.
//! No deadline, cancellation or poll is a durable control or writer grant.

#[path = "playback/direct.rs"]
mod direct;
#[path = "playback/limits.rs"]
mod limits;
#[path = "playback/recheck.rs"]
mod recheck;
#[path = "playback/visibility.rs"]
mod visibility;

use super::*;
use ito_domain::{BindingId, SelectionKey};
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver, ReadId},
    store::StoreFailure,
};

fn request(t: &Trial, selection: SelectionKey, serial: u64, index: u32) -> PieceRequest {
    PieceRequest {
        file: file(2),
        binding: t.binding,
        selection,
        range: None,
        read_id: ReadId::new(serial).expect("one-based request"),
        index,
    }
}

fn issue(t: &Trial, read: PieceRequest) {
    wait(|| match t.driver.request_piece(read, 0) {
        Ok(()) => Some(()),
        Err(StoreFailure::Busy) => None,
        Err(error) => panic!("unexpected read rejection: {error:?}"),
    });
}

fn receive(t: &Trial, read: PieceRequest) -> Vec<u8> {
    wait(|| t.driver.poll_piece(read).expect("verified alert"))
}

#[test]
fn a_held_piece_reuses_the_last_inspection_for_submission_and_collects_each_poll() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let read = request(&t, task.confirmed_selection().expect("installed"), 1, 0);
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("first");
    assert_eq!(t.settle().piece, PieceState::Idle);
    // Drain the one-time statistics header before counting ordinary replies.
    t.driver.post_stats(t.binding).expect("first sample");
    t.settle();
    let stats = || t.driver.disk_stats(t.binding).expect("read counters");
    let before = stats();
    t.driver.request_piece(read, 0).expect("held piece");
    let issued = stats();
    assert_eq!(issued.inspections, before.inspections);
    assert_eq!(issued.collections - before.collections, 1);

    let mut polls = 0;
    let bytes = wait(|| {
        polls += 1;
        t.driver.poll_piece(read).expect("verified alert")
    });
    assert_eq!(bytes, pieces::first());
    let after = stats();
    assert_eq!(after.collections - issued.collections, polls);
    assert!(after.inspections - issued.inspections <= 1);
    assert_eq!(after.v1_hashes - issued.v1_hashes, 1);
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn a_poll_reconciles_dropped_alerts_before_reusing_the_selection() {
    let t = Trial::new(pieces::metadata(), 1);
    let task = t.confirm(&[file(2)]);
    let read = request(&t, task.confirmed_selection().expect("installed"), 1, 0);
    let prior = t.settle().loss_epoch;
    issue(&t, read);
    for _ in 0..64 {
        t.driver.post_stats(t.binding).expect("fill tiny queue");
    }
    // Synchronize the posts without consuming any of their alerts.
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    let stats = || t.driver.disk_stats(t.binding).expect("read counters");
    let before = stats();
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Unavailable));
    let after = stats();
    assert_eq!(after.collections - before.collections, 1);
    assert_eq!(after.inspections - before.inspections, 1);
    assert!(t.settle().loss_epoch > prior);
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Unavailable));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn a_pause_query_cannot_hide_a_lost_read_from_the_next_poll() {
    use ito_ports::network::{NetworkDriver, NetworkHold};

    let t = Trial::new(pieces::metadata(), 1);
    let task = t.confirm(&[file(2)]);
    let read = request(&t, task.confirmed_selection().expect("installed"), 1, 0);
    let prior = t.settle().loss_epoch;
    issue(&t, read);
    for _ in 0..64 {
        t.driver.post_stats(t.binding).expect("fill tiny queue");
    }
    assert_eq!(
        t.driver.network_hold(t.binding),
        Some(NetworkHold::Unavailable)
    );
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Unavailable));
    assert!(t.settle().loss_epoch > prior);
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Unavailable));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn only_the_original_binding_and_confirmed_selection_can_request_an_intersecting_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(1)]);
    let read = request(&t, choice.key(), 1, 0);
    let denied = Err(StoreFailure::Unauthorized);
    assert_eq!(t.driver.request_piece(read, 0), denied);
    let task = t.accept(2, choice);
    let mut wrong_binding = read;
    wrong_binding.binding.id = BindingId::new(2).expect("unknown binding");
    let mut wrong_choice = read;
    wrong_choice.selection.manifest_id = ManifestId::new(72).expect("other manifest");
    for other in [
        wrong_binding,
        wrong_choice,
        PieceRequest { index: 1, ..read },
    ] {
        assert_eq!(t.driver.request_piece(other, 0), denied);
        assert_eq!(t.driver.poll_piece(other), Err(StoreFailure::Unauthorized));
    }
    assert_eq!(
        t.driver.request_piece(PieceRequest { index: 2, ..read }, 0),
        Err(StoreFailure::OutOfRange)
    );
    issue(&t, read);
    for other in [wrong_binding, wrong_choice] {
        assert!(t.driver.cancel_piece(other).is_err());
    }
    assert_eq!(t.driver.poll_piece(read), Ok(None));
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("write");
    assert_eq!(receive(&t, read), pieces::first());
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::StalePlan));
    assert_eq!(
        t.driver.request_piece(read, 0),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn an_update_cannot_change_piece_identity_or_cancel_the_next_read_of_the_same_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let key = task.confirmed_selection().expect("installed");
    let read = request(&t, key, 1, 0);
    let other = request(&t, key, 1, 1);
    let next = request(&t, key, 2, 0);
    issue(&t, read);
    assert_eq!(
        t.driver.request_piece(other, 1),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(t.driver.poll_piece(other), Err(StoreFailure::StalePlan));
    assert_eq!(t.driver.cancel_piece(other), Err(StoreFailure::StalePlan));
    assert_eq!(t.driver.request_piece(next, 1), Err(StoreFailure::Busy));
    assert_eq!(t.driver.request_piece(read, 4), Ok(()));
    assert_eq!(t.driver.poll_piece(read), Ok(None));
    t.driver.cancel_piece(read).expect("cancel deadline");
    issue(&t, next);
    t.driver.cancel_piece(read).expect("repeat cleanup");
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::StalePlan));
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("write");
    assert_eq!(receive(&t, next), pieces::first());

    // An already-held piece starts an asynchronous disk read immediately.
    // Cancel it before the next pump, then reacquire the same piece.
    let interrupted = request(&t, key, 3, 0);
    let retry = request(&t, key, 4, 0);
    t.settle();
    let drains = || {
        t.driver
            .disk_stats(t.binding)
            .expect("read counters")
            .playback_drains
    };
    let before = drains();
    issue(&t, interrupted);
    t.driver
        .cancel_piece(interrupted)
        .expect("abandon in-flight read");
    issue(&t, retry);
    assert_eq!(drains() - before, 1);
    assert_eq!(
        t.driver.poll_piece(interrupted),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(receive(&t, retry), pieces::first());
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}

#[test]
fn pause_and_stop_retire_their_requests_even_when_no_piece_has_arrived() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let task_id = task.execution().task;
    let key = task.confirmed_selection().expect("installed");
    let read = request(&t, key, 1, 1);
    let next = request(&t, key, 2, 1);
    issue(&t, read);
    t.host
        .service
        .submit(t.client.pause(3, task_id, task.control_version()))
        .expect("pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::StalePlan));
    assert_eq!(
        t.driver.request_piece(next, 1),
        Err(StoreFailure::StalePlan)
    );
    t.host
        .service
        .submit(t.client.resume(4, task_id, t.snapshot().control_version()))
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(
        t.driver.request_piece(read, 1),
        Err(StoreFailure::StalePlan)
    );
    issue(&t, next);
    t.host
        .service
        .submit(t.client.remove(5, task_id, t.snapshot().control_version()))
        .expect("remove");
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(t.driver.poll_piece(next), Err(StoreFailure::Closed));
    assert_eq!(t.driver.request_piece(next, 1), Err(StoreFailure::Closed));
    assert_eq!(t.driver.cancel_piece(next), Ok(()));
    assert_eq!(t.host.files(&t.root).release(task_id), Ok(true));
    t.driver.close().expect("retire");
}

#[test]
fn a_new_selection_cannot_inherit_a_request_even_for_a_shared_piece() {
    let t = Trial::new(pieces::metadata(), 64);
    let first = t.choose(&[file(2)]);
    let next = first
        .replace(first.manifest_id(), first.selection_version(), &[file(1)])
        .expect("change");
    let read = request(&t, first.key(), 1, 0);
    let next_read = request(&t, next.key(), 2, 0);
    t.accept(2, first);
    issue(&t, read);
    let task = t.accept(3, next);
    assert_eq!(t.driver.poll_piece(read), Err(StoreFailure::Unauthorized));
    assert_eq!(
        t.driver.request_piece(read, 0),
        Err(StoreFailure::Unauthorized)
    );
    issue(&t, next_read);
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("write");
    assert_eq!(receive(&t, next_read), pieces::first());
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}
