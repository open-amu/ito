//! Keep every disk reply under host control while sharing one session fixture across suites.

use ito_lt_sys::{DiskRequest, NativeError, TorrentLayout, TorrentSession};
use std::time::{Duration, Instant};

pub(crate) struct Trial {
    pub(crate) session: TorrentSession,
    pub(crate) read_bytes: usize,
    pub(crate) written: usize,
    pub(crate) tamper: bool,
}

impl Trial {
    pub(crate) fn new(meta: &[u8], queue: usize) -> Self {
        let mut trial = Self {
            session: TorrentSession::open(queue, meta).expect("test torrent"),
            read_bytes: 0,
            written: 0,
            tamper: false,
        };
        trial.settle();
        assert_eq!(
            trial.session.request_read(1, 0, None, 1),
            Err(NativeError::Busy)
        );
        trial
    }

    pub(crate) fn tick(&mut self) -> Result<TorrentLayout, NativeError> {
        for _ in 0..64 {
            let ticket = self.session.service(|op| {
                match op {
                    DiskRequest::Write { offset, bytes } => {
                        assert_eq!(offset as usize, self.written);
                        assert!(bytes.iter().all(|b| *b == b'x'));
                        self.written += bytes.len();
                    }
                    DiskRequest::UploadRead { .. } => panic!("offline picker attempted to upload"),
                    DiskRequest::Read { offset, bytes } => {
                        assert!(offset as usize + bytes.len() <= self.written);
                        bytes.fill(if self.tamper { b'y' } else { b'x' });
                        self.read_bytes += bytes.len();
                    }
                    DiskRequest::Clear { .. } => panic!("hash rejected"),
                    DiskRequest::Flush => {}
                }
                Ok::<_, ()>(())
            })?;
            if ticket.is_none() {
                break;
            }
        }
        self.session.inspect()
    }

    pub(crate) fn settle(&mut self) -> TorrentLayout {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let layout = self.tick().expect("disk and alerts");
            if layout.idle && layout.checked {
                return layout;
            }
            assert!(Instant::now() < deadline, "native work stalled");
            std::thread::yield_now();
        }
    }
}
