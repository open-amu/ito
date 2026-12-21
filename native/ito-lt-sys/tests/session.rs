//! Exercise the public pull API against real offline sessions. A watchdog
//! bounds a broken worker, while actual observations determine test ordering.

#![cfg(feature = "native")]

use std::time::{Duration, Instant};

use ito_lt_sys::{AlertPage, NativeAlert, NativeError, NativeSession};

fn next_page(session: &mut NativeSession, capacity: usize, already_copied: bool) -> AlertPage {
    let started = Instant::now();
    loop {
        let page = session.poll(capacity).expect("valid page");
        assert_eq!(page.loss_epoch(), 0);
        assert!(page.alerts().len() <= capacity);
        if !page.alerts().is_empty() {
            return page;
        }
        assert!(!already_copied, "previous page promised another copy");
        assert!(!page.more());
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no stats reply"
        );
        std::thread::yield_now();
    }
}

fn assert_sample(alert: &NativeAlert, expected: u64) {
    assert_eq!(alert.sequence(), expected);
    assert!(matches!(
        alert,
        NativeAlert::Stats {
            payload_bytes: 0,
            ..
        }
    ));
}

#[test]
fn invalid_limits_never_truncate_or_consume_a_queued_reply() {
    // Narrowing this value before validation would turn it into a legal one.
    let wraps_to_one = usize::try_from(u64::from(u32::MAX) + 2).ok();
    for invalid in [0, 1025, u32::MAX as usize, usize::MAX]
        .into_iter()
        .chain(wraps_to_one)
    {
        assert!(matches!(
            NativeSession::open(invalid),
            Err(NativeError::Invalid)
        ));
    }
    for queue_limit in [1, 1024] {
        let mut session = NativeSession::open(queue_limit).expect("valid threshold");
        let page = session.poll(64).expect("maximum page");
        assert_eq!(page.loss_epoch(), 0);
        assert!(page.alerts().is_empty());
        assert!(!page.more());
        session.post_stats().expect("one sample");
        for invalid in [0, 65, u32::MAX as usize, usize::MAX]
            .into_iter()
            .chain(wraps_to_one)
        {
            assert_eq!(session.poll(invalid), Err(NativeError::Invalid));
        }
        let reply = next_page(&mut session, 1, false);
        assert_sample(&reply.alerts()[0], 1);
        session.close().expect("close");
    }
}

#[test]
fn only_delivered_samples_free_request_capacity_and_pages_outlive_the_owner() {
    let mut session = NativeSession::open(1024).expect("large queue");
    for _ in 0..64 {
        session.post_stats().expect("fill request budget");
    }
    assert_eq!(session.post_stats(), Err(NativeError::Busy));
    assert_eq!(session.poll(65), Err(NativeError::Invalid));
    assert_eq!(session.post_stats(), Err(NativeError::Busy));

    let first = next_page(&mut session, 1, false);
    session.post_stats().expect("one request delivered");
    assert_eq!(session.post_stats(), Err(NativeError::Busy));

    let mut copied = first.more();
    let mut delivered = 1;
    while delivered < 65 {
        let page = next_page(&mut session, 3, copied);
        for alert in page.alerts() {
            delivered += 1;
            assert_sample(alert, delivered);
        }
        copied = page.more();
    }
    assert_eq!(delivered, 65);
    assert!(!copied);
    assert!(session.poll(64).expect("all delivered").alerts().is_empty());
    session.close().expect("close");
    assert_sample(&first.alerts()[0], 1);
}

#[test]
fn closing_one_session_cancels_its_pending_work_without_advancing_another() {
    let mut left = NativeSession::open(64).expect("left");
    let mut right = NativeSession::open(64).expect("right");
    left.post_stats().expect("left sample");
    let page = next_page(&mut left, 1, false);
    assert!(right.poll(1).expect("right").alerts().is_empty());

    left.post_stats().expect("abandoned sample");
    left.close().expect("cancel");
    assert_eq!(left.close(), Err(NativeError::Stale));
    assert_eq!(left.post_stats(), Err(NativeError::Stale));
    assert_eq!(left.poll(1), Err(NativeError::Stale));
    drop(left);

    for sequence in 1..=2 {
        right.post_stats().expect("right sample");
        let reply = next_page(&mut right, 64, false);
        assert_eq!(reply.alerts().len(), 1);
        assert_sample(&reply.alerts()[0], sequence);
    }
    right.close().expect("right shutdown");
    assert_sample(&page.alerts()[0], 1);
}
