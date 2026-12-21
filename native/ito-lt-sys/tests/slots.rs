//! Exercise the process-wide slot limit in a separate test binary so no
//! concurrent session test can perturb the exact capacity boundary.

#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, NativeSession};

#[test]
fn explicit_shutdown_and_drop_each_release_exactly_one_slot() {
    let mut sessions: Vec<_> = (0..8)
        .map(|_| NativeSession::open(64).expect("available slot"))
        .collect();
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));

    let mut closed = sessions.pop().expect("eighth session");
    closed.close().expect("explicit shutdown");
    let mut reused = NativeSession::open(64).expect("reclaimed slot");
    assert_eq!(closed.close(), Err(NativeError::Stale));
    drop(closed);
    reused.post_stats().expect("replacement is live");
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));

    drop(reused);
    let mut last = NativeSession::open(64).expect("drop reclaimed slot");
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));
    assert!(last.poll(1).expect("fresh generation").alerts().is_empty());
    last.close().expect("last shutdown");
    for mut session in sessions {
        session.close().expect("other slots unaffected");
    }
}
