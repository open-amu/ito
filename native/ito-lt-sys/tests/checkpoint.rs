//! An old bitmap cannot introduce duplicate or unselected bytes.
//! Count actual native writes separately from reported possession.

#![cfg(feature = "native")]

use ito_lt_sys::{DiskRequest, NativeError, TorrentSession};
use std::time::{Duration, Instant};

const BLOCK: usize = 16384;
const PIECE: [u8; BLOCK] = [b'x'; BLOCK];

fn metadata() -> Vec<u8> {
    // Three pieces for file a, one unselected piece for b, each filled with x.
    let mut bytes = b"d4:infod5:filesld6:lengthi49152e4:pathl1:aeed6:lengthi16384e4:pathl1:beee4:name1:x12:piece lengthi16384e6:pieces80:".to_vec();
    let digest = [
        94, 27, 153, 81, 97, 189, 22, 102, 112, 213, 74, 131, 211, 20, 167, 210, 41, 59, 108, 61,
    ];
    bytes.extend(digest.repeat(4));
    bytes.extend(b"ee");
    bytes
}

fn settle(session: &mut TorrentSession, written: &mut Vec<u64>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = session
            .service(|request| {
                match request {
                    DiskRequest::UploadRead { .. } => panic!("offline picker attempted to upload"),
                    DiskRequest::Read { offset, bytes } => {
                        assert!(written.contains(&offset));
                        bytes.copy_from_slice(&PIECE);
                    }
                    DiskRequest::Write { offset, bytes } => {
                        assert_eq!(bytes, &PIECE);
                        written.push(offset);
                    }
                    DiskRequest::Clear { .. } => panic!("unexpected bad data"),
                    DiskRequest::Flush => {}
                }
                Ok::<_, ()>(())
            })
            .expect("service");
        if let Some(outcome) = result {
            outcome.expect("ticket");
        }
        let snapshot = session.inspect().expect("snapshot");
        assert!(!snapshot.transferring && snapshot.payload_bytes == 0);
        if snapshot.idle && snapshot.checked {
            return;
        }
        assert!(Instant::now() < deadline, "unsettled picker");
        std::thread::yield_now();
    }
}

#[test]
fn a_later_piece_can_play_while_earlier_candidates_wait_but_each_is_submitted_only_once() {
    let mut session = TorrentSession::open(64, &metadata()).expect("open");
    let mut writes = Vec::new();
    settle(&mut session, &mut writes);
    assert_eq!(session.restart_ready(0), Ok(true));
    assert_eq!(session.restart_ready(4), Err(NativeError::Invalid));
    assert_eq!(session.capture(), Err(NativeError::Busy));
    session.select(&[true, false]).expect("selection");
    settle(&mut session, &mut writes);
    assert_eq!(session.restart_piece(1, &PIECE), Err(NativeError::Busy));
    session.pause(true).expect("require pause");
    settle(&mut session, &mut writes);
    assert_eq!(session.capture(), Ok(vec![false; 4]));
    assert_eq!(session.restart_piece(3, &PIECE), Err(NativeError::Invalid));
    assert_eq!(session.restart_piece(1, &[]), Err(NativeError::Invalid));
    assert_eq!(
        session.restart_piece(1, &vec![0; (4 << 20) + 1]),
        Err(NativeError::Invalid)
    );
    assert_eq!(session.submit_piece(1, &PIECE), Err(NativeError::Busy));
    assert_eq!(session.recheck(1, &PIECE), Err(NativeError::Invalid));
    assert_eq!(session.restart_piece(1, &PIECE), Ok(()));
    assert_eq!(session.capture(), Err(NativeError::Busy));
    settle(&mut session, &mut writes);
    assert_eq!(session.request_read(1, 0, None, 0), Err(NativeError::Busy));
    session
        .request_read(2, 1, None, 0)
        .expect("verified during pause");
    settle(&mut session, &mut writes);
    assert_eq!(session.poll_read(2), Ok(Some(PIECE.to_vec())));
    session.request_read(3, 1, Some(79..144), 0).expect("slice");
    settle(&mut session, &mut writes);
    assert_eq!(session.poll_read(3), Ok(Some(PIECE[79..144].to_vec())));
    assert_eq!(session.restart_piece(1, &PIECE), Err(NativeError::Invalid));
    assert_eq!(session.restart_piece(0, &PIECE), Ok(()));
    settle(&mut session, &mut writes);
    for index in [0, 1] {
        assert_eq!(
            session.restart_piece(index, &PIECE),
            Err(NativeError::Invalid)
        );
    }
    assert_eq!(session.restart_piece(2, &PIECE), Ok(()));
    settle(&mut session, &mut writes);
    assert_eq!(session.capture(), Ok(vec![true, true, true, false]));
    assert_eq!(writes, [BLOCK as u64, 0, 2 * BLOCK as u64]);
    // Hold a complete reply and a sliced reply, then enqueue a third
    // slice without calling inspect to dispatch its first disk read.
    session.request_read(4, 0, None, 0).expect("whole");
    settle(&mut session, &mut writes);
    session.request_read(5, 1, Some(7..19), 0).expect("stream");
    settle(&mut session, &mut writes);
    session.request_read(6, 2, Some(2..11), 0).expect("waiting");
    assert_eq!(session.poll_read(6), Ok(None));
    session.reset().expect("retire picker");
    for request in 4..=6 {
        assert_eq!(
            session.poll_read(request).map(|b| b.map(|v| v.len())),
            Err(NativeError::Stale)
        );
    }
    session.close().expect("release");
    assert_eq!(session.restart_ready(2), Err(NativeError::Stale));
    assert_eq!(session.restart_piece(2, &PIECE), Err(NativeError::Stale));
    assert_eq!(session.capture(), Err(NativeError::Stale));
}
