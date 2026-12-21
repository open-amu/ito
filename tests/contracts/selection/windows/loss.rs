//! A lost native read retires its ID without revoking grants or handing
//! a stale completion to another reader.

use super::*;

#[test]
fn losing_a_shared_reply_preserves_the_other_ticket_and_both_leases() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("first reader");
    let b = playback.open(file(7)).expect("second reader");
    let due = deadline();
    let first = playback.seek(a, 0, 1, due).expect("first");
    let second = playback.seek(b, 1, 3, due).expect("second");
    assert!(matches!(playback.poll(first), Ok(RangeStatus::Waiting(_))));
    assert!(matches!(playback.poll(second), Ok(RangeStatus::Waiting(_))));
    let [(original, _)] = driver.requests.borrow()[..] else {
        panic!("one shared request")
    };

    driver
        .response_error
        .set(Some((original, StoreFailure::Unavailable)));
    driver.cancel_error.set(Some(StoreFailure::Unavailable));
    assert_eq!(playback.poll(first), Err(StoreFailure::Unavailable.into()));
    assert_eq!(playback.poll(first), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(3));
    assert_eq!(t.host.scheduler.usage().expect("leases").messages, 2);
    assert_eq!(&*driver.cancellations.borrow(), &[original]);

    driver.reply(original, b"BAD!");
    assert_eq!(playback.poll(second), Ok(RangeStatus::Waiting(gap(1, 4))));
    assert_eq!(&*driver.cancellations.borrow(), &[original, original]);
    let fresh = driver.requests.borrow()[1].0;
    assert_ne!(fresh.read_id, original.read_id);
    driver.reply(fresh, b"abcd");
    let retry = playback.seek(a, 0, 2, due).expect("same lease");
    assert_eq!(playback.poll(second), Ok(RangeStatus::Ready(b"bcd")));
    assert_eq!(playback.poll(retry), Ok(RangeStatus::Ready(b"ab")));
    assert_eq!(driver.replies.borrow().len(), 1);
    playback.close().expect("close");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn unavailable_submission_or_deadline_update_preserves_the_existing_reader() {
    for updating in [false, true] {
        let t = Trial::new();
        let driver = Pieces::new(&t, choice(&[file(7)]));
        let mut playback = driver.playback();
        let a = playback.open(file(7)).expect("first reader");
        let b = playback.open(file(7)).expect("second reader");
        let original = playback.seek(a, 0, 2, deadline()).expect("first");
        assert!(matches!(
            playback.poll(original),
            Ok(RangeStatus::Waiting(_))
        ));
        let offset = if updating { 1 } else { 4 };
        let second = playback
            .seek(b, offset, 1, Instant::now() + Duration::from_secs(2))
            .expect("second");
        driver.request_error.set(Some(StoreFailure::Unavailable));
        assert_eq!(playback.poll(second), Err(StoreFailure::Unavailable.into()));
        assert_eq!(playback.poll(second), Err(StoreFailure::StalePlan.into()));
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(2));
        assert_eq!(t.host.scheduler.usage().expect("leases").messages, 2);
        let [(old, _), (failed, _)] = driver.requests.borrow()[..] else {
            panic!("second request")
        };
        assert_eq!(old == failed, updating);
        assert!(matches!(
            playback.poll(original),
            Ok(RangeStatus::Waiting(_))
        ));
        let current = driver.requests.borrow().last().expect("request").0;
        if updating {
            assert_ne!(current, old);
            driver.reply(current, b"abcd");
        } else {
            driver.reply(old, b"abcd");
        }
        assert_eq!(playback.poll(original), Ok(RangeStatus::Ready(b"ab")));
        playback.seek(b, 2, 1, deadline()).expect("reuse reader");
    }
}

#[test]
fn losing_an_unrelated_in_flight_read_does_not_fail_the_polled_ticket() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("first reader");
    let b = playback.open(file(7)).expect("second reader");
    let first = playback.seek(a, 1, 3, deadline()).expect("first");
    let second = playback.seek(b, 4, 1, deadline()).expect("second");
    assert!(matches!(playback.poll(first), Ok(RangeStatus::Waiting(_))));
    assert!(matches!(playback.poll(second), Ok(RangeStatus::Waiting(_))));
    let [(left, _), (right, _)] = driver.requests.borrow()[..] else {
        panic!("disjoint pieces")
    };
    driver
        .response_error
        .set(Some((right, StoreFailure::Unavailable)));
    driver.reply(left, b"abcd");
    assert_eq!(playback.poll(first), Ok(RangeStatus::Ready(b"bcd")));
    assert_eq!(&*driver.cancellations.borrow(), &[right]);
    assert_eq!(playback.poll(second), Ok(RangeStatus::Waiting(gap(4, 5))));
    let fresh = driver.requests.borrow()[2].0;
    assert_ne!(fresh, right);
    driver.reply(fresh, b"e");
    assert_eq!(playback.poll(second), Ok(RangeStatus::Ready(b"e")));
}

#[test]
fn revocation_during_a_lost_reply_closes_every_lease_before_reporting_the_fault() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("first reader");
    let b = playback.open(file(7)).expect("second reader");
    let first = playback.seek(a, 0, 4, deadline()).expect("first");
    let second = playback.seek(b, 4, 1, deadline()).expect("second");
    assert!(matches!(playback.poll(first), Ok(RangeStatus::Waiting(_))));
    let request = driver.requests.borrow()[0].0;
    driver
        .response_error
        .set(Some((request, StoreFailure::Unavailable)));
    driver.revoke.set(true);
    assert_eq!(playback.poll(first), Err(StoreFailure::Unauthorized.into()));
    assert_eq!(playback.poll(second), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage().expect("closed").messages, 0);
    assert_eq!(&*driver.cancellations.borrow(), &[request]);
}

#[test]
fn repeated_cleanup_errors_cannot_reissue_a_retired_id_or_stall_an_independent_ticket() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("first reader");
    let b = playback.open(file(7)).expect("second reader");
    let first = playback.seek(a, 0, 4, deadline()).expect("first");
    let second = playback.seek(b, 4, 1, deadline()).expect("second");
    assert!(matches!(playback.poll(first), Ok(RangeStatus::Waiting(_))));
    assert!(matches!(playback.poll(second), Ok(RangeStatus::Waiting(_))));
    let [(left, _), (right, _)] = driver.requests.borrow()[..] else {
        panic!("disjoint pieces")
    };
    driver.cancel_error.set(Some(StoreFailure::Busy));
    assert_eq!(playback.cancel(first), Err(StoreFailure::Busy.into()));
    driver.cancel_error.set(Some(StoreFailure::Unavailable));
    driver.reply(left, b"BAD!");
    driver.reply(right, b"e");
    assert_eq!(playback.poll(second), Ok(RangeStatus::Ready(b"e")));
    assert_eq!(playback.poll(first), Err(StoreFailure::StalePlan.into()));
    assert!(driver.replies.borrow().contains_key(&left.read_id));
    assert!(
        driver
            .cancellations
            .borrow()
            .iter()
            .all(|request| *request == left)
    );
    assert_eq!(driver.requests.borrow().len(), 2);
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(1));
}
