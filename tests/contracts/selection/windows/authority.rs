//! Cached and in-flight pieces both lose authority on a new intent.

use super::*;

#[test]
fn revocation_inside_a_driver_call_discards_the_fully_assembled_range() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let ticket = playback.seek(reader, 0, 4, deadline()).expect("window");
    assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Waiting(_))));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    driver.revoke.set(true);
    assert_eq!(
        playback.poll(ticket),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage().expect("released").messages, 0);
}

#[test]
fn pause_revokes_even_ready_bytes_and_retirement_still_waits_for_reader_close() {
    for remove in [false, true] {
        let t = Trial::new();
        let driver = Pieces::new(&t, choice(&[file(7)]));
        let task = t.snapshot();
        let id = task.execution().task;
        let mut playback = driver.playback();
        let reader = playback.open(file(7)).expect("reader");
        let ticket = playback.seek(reader, 0, 4, deadline()).expect("window");
        assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Waiting(_))));
        driver.reply(driver.requests.borrow()[0].0, b"abcd");
        assert_eq!(playback.poll(ticket), Ok(RangeStatus::Ready(b"abcd")));
        if remove {
            t.host
                .service
                .submit(t.client.remove(3, id, task.control_version()))
                .expect("remove");
            assert_eq!(
                t.host.controls(&t.driver).drive(t.binding),
                Ok(Progress::Drained)
            );
            assert_eq!(t.host.files(&t.root).release(id), Ok(false));
        } else {
            t.host
                .service
                .submit(t.client.pause(3, id, task.control_version()))
                .expect("pause");
        }
        assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
        playback.close().expect("close");
        if remove {
            assert_eq!(t.host.files(&t.root).release(id), Ok(true));
        }
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    }
}

#[test]
fn a_malformed_piece_fails_closed_and_a_new_lease_can_retry_after_busy() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    for bytes in [b"abc".as_slice(), b"abcde".as_slice()] {
        let mut playback = driver.playback();
        let reader = playback.open(file(7)).expect("reader");
        let ticket = playback.seek(reader, 0, 1, deadline()).expect("one byte");
        driver.request_error.set(Some(StoreFailure::Busy));
        for _ in 0..2 {
            assert_eq!(playback.poll(ticket), Ok(RangeStatus::Waiting(gap(0, 1))));
        }
        let request = driver.requests.borrow().last().expect("request").0;
        driver.reply(request, bytes);
        assert_eq!(playback.poll(ticket), Err(WorkerError::UnmatchedReply));
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    }
}

#[test]
fn a_second_owner_cannot_forge_a_shared_reader_or_cancel_another_groups_ticket() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut a = driver.playback();
    let mut b = driver.playback();
    let reader = a.open(file(7)).expect("lease");
    assert_eq!(b.open(file(7)), Err(StoreFailure::Busy.into()));
    let ticket = a.seek(reader, 0, 3, deadline()).expect("window");
    assert_eq!(b.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert_eq!(b.cancel(ticket), Err(StoreFailure::StalePlan.into()));
    assert!(matches!(a.poll(ticket), Ok(RangeStatus::Waiting(_))));
    drop(a);
    assert_eq!(driver.cancellations.borrow().len(), 1);
    assert_ne!(b.open(file(7)).expect("next"), reader);
}

#[test]
fn a_failed_last_cancellation_retires_the_ticket_and_retries_before_reusing_that_piece() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let old = playback.seek(reader, 0, 2, deadline()).expect("window");
    assert!(matches!(playback.poll(old), Ok(RangeStatus::Waiting(_))));
    let request = driver.requests.borrow()[0].0;
    driver.cancel_error.set(Some(StoreFailure::Busy));
    assert_eq!(
        playback.seek(reader, 1, 2, deadline()),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(playback.poll(old), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    driver.reply(request, b"old!");
    let new = playback.seek(reader, 1, 2, deadline()).expect("retry");
    assert_ne!(old, new);
    assert_eq!(playback.poll(old), Err(StoreFailure::StalePlan.into()));
    assert_eq!(&*driver.cancellations.borrow(), &[request, request]);
    assert!(matches!(playback.poll(new), Ok(RangeStatus::Waiting(_))));
    assert!(driver.requests.borrow()[1].0.read_id > request.read_id);
}

#[test]
fn a_poll_that_only_collects_rechecks_after_the_reply_and_still_discards_it_on_pause() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let task = t.snapshot();
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let ticket = playback.seek(reader, 0, 4, deadline()).expect("window");
    assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Waiting(_))));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    t.host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    // The turn issued nothing, so it collected the reply before its only recheck.
    assert!(driver.replies.borrow().is_empty());
    assert!(driver.cancellations.borrow().is_empty());
    assert_eq!(driver.requests.borrow().len(), 1);
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn a_paused_lease_never_starts_native_work() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let task = t.snapshot();
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let ticket = playback.seek(reader, 0, 4, deadline()).expect("window");
    t.host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert!(driver.requests.borrow().is_empty());
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}
