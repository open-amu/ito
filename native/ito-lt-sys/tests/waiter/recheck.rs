//! The same native ticket must survive a paused recheck across owner turns.

use super::*;

fn rechecking() -> TorrentSession {
    let mut session = selected();
    session.submit_piece(0, &PIECE).expect("piece");
    settle(&mut session);
    session.pause(true).expect("pause");
    settle(&mut session);
    session.reset().expect("reset");
    settle(&mut session);
    session.select(&[true]).expect("selection");
    settle(&mut session);
    session.recheck(0, &PIECE).expect("recheck");
    session
}

#[test]
fn recheck_retains_one_write_and_discards_partial_reads_until_completion_or_close() {
    for cancel in [false, true] {
        let mut session = rechecking();
        let mut waiter = session.disk_waiter().expect("disk");
        for write in [true, false] {
            assert_eq!(waiter.wait(Duration::from_secs(10)), Ok(true));
            for _ in 0..2 {
                let mut deferred = false;
                let result = session.service_with_recheck_retry(
                    |request| {
                        match request {
                            DiskRequest::Write { offset: 0, bytes } if write => {
                                assert_eq!(bytes, &PIECE);
                            }
                            DiskRequest::Read { offset: 0, bytes } if !write => {
                                assert_eq!(bytes, &[0; BLOCK]);
                                bytes[0] = 42;
                            }
                            _ => panic!("expected the same data ticket"),
                        }
                        Err("wait")
                    },
                    |_| {
                        deferred = true;
                        true
                    },
                );
                assert_eq!(result, Ok(Some(Err("wait"))));
                assert!(deferred);
                assert_eq!(waiter.wait(Duration::ZERO), Ok(false));
            }
            if write {
                assert_eq!(
                    session.service(|request| {
                        assert!(matches!(request, DiskRequest::Write { offset: 0, bytes } if bytes == PIECE));
                        Ok::<_, ()>(())
                    }),
                    Ok(Some(Ok(())))
                );
            }
        }
        if !cancel {
            settle(&mut session);
            assert_eq!(session.have(0), Ok(true));
        }
        session.close().expect("join");
        assert_eq!(waiter.wait(Duration::ZERO), Err(NativeError::Stale));
    }
}
