//! Ordering must never grant a file or retire an outstanding read.
#![cfg(feature = "native")]

use ito_lt_sys::{DiskRequest, NativeError, TorrentLayout, TorrentSession};
use std::time::{Duration, Instant};

fn settle(session: &mut TorrentSession) -> TorrentLayout {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        session
            .service(|request| {
                assert!(
                    matches!(request, DiskRequest::Flush),
                    "unexpected disk access"
                );
                Ok::<_, ()>(())
            })
            .expect("service");
        let layout = session.inspect().expect("snapshot");
        if layout.idle && layout.checked {
            return layout;
        }
        assert!(Instant::now() < deadline, "picker stalled");
        std::thread::yield_now();
    }
}

fn files() -> TorrentSession {
    // The boundary belongs to both a and b, c occupies a whole, separate piece.
    let mut meta = b"d4:infod5:filesld6:lengthi16385e4:pathl1:aeed6:lengthi16383e4:pathl1:bee\
        d6:lengthi16384e4:pathl1:ceee4:name1:x12:piece lengthi16384e6:pieces60:"
        .to_vec();
    meta.extend([42; 60]);
    meta.extend(b"ee");
    let mut session = TorrentSession::open(64, &meta).expect("metadata");
    settle(&mut session);
    session
}

#[test]
fn preferences_change_only_selected_pieces_and_reset_on_a_new_choice() {
    let mut t = files();
    let ordinary = [0, 0, 0];
    let second = [0, 1, 0];
    assert_eq!(t.prefer_files(&second), Err(NativeError::Busy));
    t.select(&[true, true, false]).expect("first choice");
    let before = settle(&mut t);
    assert_eq!(t.inspect_preferences(&ordinary), Ok(true));
    assert_eq!(t.inspect_preferences(&second), Ok(false));
    t.prefer_files(&second).expect("second first");
    for flags in [&[][..], &[1], &[0, 2, 0], &[0, 0, 1], &[0, 1, 0, 0]] {
        assert_eq!(t.prefer_files(flags), Err(NativeError::Invalid));
        assert_eq!(t.inspect_preferences(flags), Err(NativeError::Invalid));
        assert_eq!(t.inspect_preferences(&second), Ok(true));
    }
    assert_eq!(settle(&mut t), before);
    assert_eq!(t.request_read(1, 2, None, 0), Err(NativeError::Invalid));
    t.select(&[false, true, true]).expect("new choice");
    settle(&mut t);
    assert_eq!(t.inspect_preferences(&ordinary), Ok(true));
    assert_eq!(t.inspect_preferences(&second), Ok(false));
    assert_eq!(t.request_read(1, 0, None, 0), Err(NativeError::Invalid));
    t.request_read(1, 1, None, 0).expect("boundary");
    t.close().expect("join with pending deadline");
}

#[test]
fn preferences_keep_a_deadline_and_restore_the_latest_baseline_after_cancel() {
    let mut t = files();
    t.select(&[true, true, false]).expect("selection");
    let before = settle(&mut t);
    t.request_read(1, 1, None, 0).expect("deadline");
    for flags in [[1, 0, 0], [0, 0, 0], [0, 1, 0], [0, 1, 0]] {
        t.prefer_files(&flags).expect("reorder");
        assert_eq!(t.inspect_preferences(&flags), Ok(true));
        assert_eq!(t.poll_read(1), Ok(None));
    }
    t.cancel_read(1).expect("cancel");
    assert_eq!(t.inspect_preferences(&[0, 1, 0]), Ok(true));
    assert_eq!(settle(&mut t), before);
    t.pause(true).expect("pause");
    assert!(settle(&mut t).paused);
    t.prefer_files(&[1, 0, 0]).expect("paused");
    assert_eq!(t.inspect_preferences(&[1, 0, 0]), Ok(true));
    t.close().expect("join");
    assert_eq!(t.prefer_files(&[0, 0, 0]), Err(NativeError::Stale));
}

#[test]
fn a_reset_clears_preferences_even_if_the_same_files_are_selected_again() {
    let mut t = files();
    t.select(&[true, true, false]).expect("selection");
    settle(&mut t);
    t.prefer_files(&[1, 0, 0]).expect("prefer");
    t.pause(true).expect("pause");
    assert!(settle(&mut t).paused);
    t.reset().expect("reset");
    settle(&mut t);
    assert_eq!(t.inspect_preferences(&[1, 0, 0]), Err(NativeError::Busy));
    t.select(&[true, true, false]).expect("reselect");
    assert!(settle(&mut t).paused);
    assert_eq!(t.inspect_preferences(&[0, 0, 0]), Ok(true));
    t.close().expect("join");
}

#[test]
fn a_virtual_pad_cannot_be_promoted_even_when_it_shares_a_selected_piece() {
    let mut meta =
        b"d4:infod5:filesld6:lengthi1e4:pathl1:aeed4:attr1:p6:lengthi16383e4:pathl1:beee\
        4:name1:x12:piece lengthi16384e6:pieces20:"
            .to_vec();
    meta.extend([42; 20]);
    meta.extend(b"ee");
    let mut t = TorrentSession::open(64, &meta).expect("metadata");
    assert!(settle(&mut t).files[1].padding);
    t.select(&[true, false]).expect("selection");
    settle(&mut t);
    t.prefer_files(&[1, 0]).expect("payload");
    assert_eq!(t.prefer_files(&[1, 1]), Err(NativeError::Invalid));
    assert_eq!(t.inspect_preferences(&[1, 0]), Ok(true));
    t.close().expect("join");
}
