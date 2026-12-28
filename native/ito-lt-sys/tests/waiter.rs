//! A waiter on another thread learns of a real disk request without taking
//! it. Closing the session releases a blocked waiter and retires its handle
//! for good, even after the slot is reused.

#![cfg(feature = "native")]

#[path = "waiter/recheck.rs"]
mod recheck;

use ito_lt_sys::{DiskRequest, NativeError, TorrentSession};
use std::{
    thread,
    time::{Duration, Instant},
};

const BLOCK: usize = 16384;
const PIECE: [u8; BLOCK] = [b'x'; BLOCK];

fn metadata() -> Vec<u8> {
    let mut bytes = b"d4:infod6:lengthi16384e4:name1:x12:piece lengthi16384e6:pieces20:".to_vec();
    // SHA-1 of 16 KiB of the byte 'x'.
    bytes.extend([
        94, 27, 153, 81, 97, 189, 22, 102, 112, 213, 74, 131, 211, 20, 167, 210, 41, 59, 108, 61,
    ]);
    bytes.extend(b"ee");
    bytes
}

fn settle(session: &mut TorrentSession) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let job = session
            .service(|request| {
                match request {
                    DiskRequest::Write { bytes, .. } => assert_eq!(bytes, &PIECE),
                    DiskRequest::Read { bytes, .. } => bytes.copy_from_slice(&PIECE),
                    DiskRequest::Flush => {}
                    DiskRequest::UploadRead { .. } | DiskRequest::Clear { .. } => {
                        panic!("unexpected disk request")
                    }
                }
                Ok::<_, ()>(())
            })
            .expect("service");
        if let Some(outcome) = job {
            outcome.expect("ticket");
            continue;
        }
        let snapshot = session.inspect().expect("snapshot");
        if snapshot.idle && snapshot.checked {
            return;
        }
        assert!(Instant::now() < deadline, "unsettled disk");
        thread::yield_now();
    }
}

fn selected() -> TorrentSession {
    let mut session = TorrentSession::open(64, &metadata()).expect("open");
    settle(&mut session);
    session.select(&[true]).expect("selection");
    settle(&mut session);
    session
}

#[test]
fn a_waiter_reports_each_published_request_once_and_leaves_it_for_service() {
    let mut session = selected();
    let mut waiter = session.disk_waiter().expect("waiter");
    assert_eq!(waiter.wait(Duration::ZERO), Ok(false), "idle disk");
    session.submit_piece(0, &PIECE).expect("piece");
    assert_eq!(waiter.wait(Duration::from_secs(10)), Ok(true));
    // The single exchange cannot publish another request until this one is
    // serviced, so nothing newer can be waiting.
    assert_eq!(waiter.wait(Duration::ZERO), Ok(false), "reported twice");
    settle(&mut session);
    assert_eq!(session.have(0), Ok(true));
    session.close().expect("close");
}

#[test]
fn closing_releases_a_blocked_waiter_and_retires_its_handle() {
    let mut session = selected();
    let mut waiter = session.disk_waiter().expect("waiter");
    // Whether close comes first or not, the wait ends long before its timeout.
    let blocked = thread::spawn(move || {
        let started = Instant::now();
        let result = waiter.wait(Duration::from_secs(60));
        (result, started.elapsed(), waiter)
    });
    session.close().expect("close");
    let (result, elapsed, mut waiter) = blocked.join().expect("waiter thread");
    assert_eq!(result, Err(NativeError::Stale));
    assert!(
        elapsed < Duration::from_secs(30),
        "close did not release the wait"
    );
    assert_eq!(session.disk_waiter().map(drop), Err(NativeError::Stale));
    assert_eq!(session.close(), Err(NativeError::Stale));

    // A later session may take the same slot. The old handle never reaches it.
    let mut replacement = selected();
    assert_eq!(waiter.wait(Duration::ZERO), Err(NativeError::Stale));
    replacement.close().expect("close replacement");
}

fn defer(session: &mut TorrentSession) {
    let mut waiter = session.disk_waiter().expect("first ticket");
    assert_eq!(waiter.wait(Duration::from_secs(10)), Ok(true));
    for _ in 0..2 {
        let result = session.service_with_flush_retry(
            |request| {
                assert!(matches!(request, DiskRequest::Flush));
                Err("waiting")
            },
            |cause| *cause == "waiting",
        );
        assert_eq!(result, Ok(Some(Err("waiting"))));
        assert_eq!(waiter.wait(Duration::ZERO), Ok(false));
    }
}

#[test]
fn a_deferred_flush_can_finish_on_the_original_ticket_or_be_cancelled_by_close() {
    for cancel in [false, true] {
        let mut session = TorrentSession::open(64, &metadata()).expect("session");
        defer(&mut session);
        if !cancel {
            assert_eq!(
                session.service(|request| {
                    assert!(matches!(request, DiskRequest::Flush));
                    Ok::<_, ()>(())
                }),
                Ok(Some(Ok(())))
            );
            settle(&mut session);
        }
        session.close().expect("cancel or join");
        assert_eq!(
            session.service(|_| Ok::<_, ()>(())),
            Err(NativeError::Stale)
        );
    }
}

#[test]
fn a_failed_write_never_asks_for_a_flush_retry_or_returns_its_buffer_twice() {
    let mut session = selected();
    let mut waiter = session.disk_waiter().expect("write");
    session.submit_piece(0, &PIECE).expect("piece");
    assert_eq!(waiter.wait(Duration::from_secs(10)), Ok(true));
    let result = session.service_with_flush_retry(
        |request| {
            assert!(matches!(request, DiskRequest::Write { .. }));
            Err("failed")
        },
        |_| panic!("must not repeat a failed write"),
    );
    assert_eq!(result, Ok(Some(Err("failed"))));
    assert!(!matches!(
        session.service::<()>(|_| panic!("no retry")),
        Ok(Some(_))
    ));
    session.close().expect("join");
}
