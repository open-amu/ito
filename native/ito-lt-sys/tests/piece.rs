//! Exercise the entire admission budget on one real add_piece call.
//! The test disk validates every transfer and refuses read-before-write.
#![cfg(feature = "native")]

use ito_lt_sys::{DiskRequest, Ingest, NativeError, Priorities, TorrentLayout, TorrentSession};
use std::time::{Duration, Instant};

const MAX: usize = 4 << 20;
const BLOCK: usize = 1 << 14;
const TRANSFER: usize = 1 << 20;

fn metadata() -> Vec<u8> {
    let mut bytes =
        b"d4:infod6:lengthi4194304e4:name1:x12:piece lengthi4194304e6:pieces20:".to_vec();
    // SHA-1 of 4 MiB of the byte 'x'.
    bytes.extend([
        73, 57, 57, 110, 126, 114, 26, 69, 220, 13, 21, 40, 206, 51, 100, 131, 163, 119, 78, 161,
    ]);
    // An opaque extension of info counts against the same byte budget.
    bytes.extend(b"1:z");
    let filler = MAX - bytes.len() - 10;
    bytes.extend(format!("{filler}:").bytes());
    bytes.resize(MAX - 2, b'0');
    bytes.extend(b"ee");
    bytes
}

#[derive(Default)]
struct Disk {
    written: usize,
    read: usize,
    reads: usize,
}

impl Disk {
    fn settle(&mut self, owner: &mut TorrentSession) -> TorrentLayout {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "disk progress stalled");
            let job = owner
                .service(|op| {
                    match op {
                        // Queued neighbours may share one request.
                        DiskRequest::Write { offset, bytes } => {
                            assert_eq!(offset, self.written as u64);
                            assert!(bytes.len() % BLOCK == 0 && bytes.len() <= TRANSFER);
                            assert!(bytes.iter().all(|&byte| byte == b'x'));
                            self.written += bytes.len();
                        }
                        DiskRequest::UploadRead { .. } => {
                            panic!("offline picker attempted to upload")
                        }
                        DiskRequest::Read { offset, bytes } => {
                            assert_eq!(offset, self.read as u64);
                            assert_eq!(bytes.len(), TRANSFER);
                            self.read += bytes.len();
                            self.reads += 1;
                            assert!(self.read <= self.written);
                            bytes.fill(b'x');
                        }
                        DiskRequest::Clear { .. } => panic!("unexpected hash failure"),
                        DiskRequest::Flush => {}
                    }
                    Ok::<_, ()>(())
                })
                .expect("ticket");
            if job.is_none() {
                let state = owner.inspect().expect("full inventory");
                if state.checked && state.idle {
                    return state;
                }
                std::thread::yield_now();
            }
        }
    }
}

#[test]
fn the_largest_piece_and_metadata_fit_and_one_more_byte_is_never_sent() {
    let mut meta = metadata();
    meta.push(0);
    assert!(matches!(
        TorrentSession::open(64, &meta),
        Err(NativeError::Invalid)
    ));
    meta.pop();
    let mut owner = TorrentSession::open(64, &meta).expect("maximum metadata");
    let mut disk = Disk::default();
    assert_eq!(disk.settle(&mut owner).priorities, Priorities::Unset);
    owner.select(&[true]).expect("select");
    assert_eq!(disk.settle(&mut owner).priorities, Priorities::Confirmed);
    let mut piece = vec![b'x'; MAX + 1];
    assert_eq!(owner.submit_piece(0, &piece), Err(NativeError::Invalid));
    piece.pop();
    owner.submit_piece(0, &piece).expect("maximum piece");
    piece.fill(0);
    assert_eq!(disk.settle(&mut owner).ingest, Ingest::Idle);
    assert_eq!((disk.written, disk.read), (MAX, MAX));
    // Verification reads the piece back in whole transfers.
    assert_eq!(disk.reads, MAX / TRANSFER);
    assert_eq!(owner.have(0), Ok(true));
    owner.close().expect("join");
    assert_eq!(owner.close(), Err(NativeError::Stale));
    assert_eq!(owner.inspect(), Err(NativeError::Stale));
}
