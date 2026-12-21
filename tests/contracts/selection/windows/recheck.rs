//! A delayed damage report covers exactly the windows that can expose
//! that piece, even if another ticket happened to poll the driver.

use super::*;

#[test]
fn failed_verification_revokes_assembled_and_pending_cuts_but_not_disjoint_bytes() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("ready reader");
    let b = playback.open(file(7)).expect("pending reader");
    let c = playback.open(file(7)).expect("disjoint reader");
    let ready = playback.seek(a, 0, 3, deadline()).expect("first");
    assert!(matches!(playback.poll(ready), Ok(RangeStatus::Waiting(_))));
    driver.reply(driver.requests.borrow()[0].0, b"abcd");
    assert_eq!(playback.poll(ready), Ok(RangeStatus::Ready(b"abc")));

    let pending = playback.seek(b, 1, 4, deadline()).expect("both pieces");
    let disjoint = playback.seek(c, 4, 1, deadline()).expect("last piece");
    assert!(matches!(
        playback.poll(pending),
        Ok(RangeStatus::Waiting(_))
    ));
    let [_, (left, _), (right, _)] = driver.requests.borrow()[..] else {
        panic!("first piece requested again")
    };
    let cause = StoreFailure::PieceRecheckRequired {
        piece_index: left.index,
    };
    driver.response_error.set(Some((left, cause)));
    driver.reply(right, b"e");
    assert_eq!(playback.poll(disjoint), Ok(RangeStatus::Ready(b"e")));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(1));
    assert_eq!(t.host.scheduler.usage().expect("leases").messages, 3);
    for stale in [ready, pending] {
        assert_eq!(playback.poll(stale), Err(cause.into()));
        assert_eq!(playback.poll(stale), Err(StoreFailure::StalePlan.into()));
    }
    assert_eq!(&*driver.cancellations.borrow(), &[left]);
    assert_eq!(playback.poll(disjoint), Ok(RangeStatus::Ready(b"e")));
    playback.seek(a, 4, 1, deadline()).expect("new seek");
    playback.close().expect("close");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn an_incorrect_piece_index_in_a_recheck_report_is_a_protocol_error() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let ticket = playback.seek(reader, 0, 2, deadline()).expect("window");
    assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Waiting(_))));
    let first = driver.requests.borrow()[0].0;
    let other = StoreFailure::PieceRecheckRequired {
        piece_index: first.index + 1,
    };
    driver.response_error.set(Some((first, other)));
    assert_eq!(playback.poll(ticket), Err(WorkerError::UnmatchedReply));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage().expect("closed").messages, 0);
}
