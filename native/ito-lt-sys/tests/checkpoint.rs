//! An old bitmap cannot introduce out-of-order or unselected bytes.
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
fn checkpoint_replay_is_ordered_selected_and_independent_of_offline_submission() {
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
    for index in [0, 1] {
        assert_eq!(
            session.restart_piece(index, &PIECE),
            Err(NativeError::Invalid)
        );
    }
    assert_eq!(session.restart_piece(2, &PIECE), Ok(()));
    settle(&mut session, &mut writes);
    assert_eq!(session.capture(), Ok(vec![false, true, true, false]));
    assert_eq!(writes, [BLOCK as u64, 2 * BLOCK as u64]);
    session.close().expect("release");
    assert_eq!(session.restart_ready(2), Err(NativeError::Stale));
    assert_eq!(session.restart_piece(2, &PIECE), Err(NativeError::Stale));
    assert_eq!(session.capture(), Err(NativeError::Stale));
}
