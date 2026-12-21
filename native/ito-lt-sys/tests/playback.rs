//! Drive the real native scheduler while holding each disk response under
//! host control. No reader is allowed to infer bytes from picker state.
#![cfg(feature = "native")]

use ito_lt_sys::{
    DiskRequest, MAX_READ_BYTES, MAX_READ_REQUESTS, NativeError, Priorities, TorrentLayout,
    TorrentSession,
};
use std::time::{Duration, Instant};

const MAX: usize = 4 << 20;
const BLOCK: usize = 1 << 14;

// SHA-1 of 4 MiB of 'x'. Only the large-piece test submits these bytes.
const DIGEST: [u8; 20] = [
    73, 57, 57, 110, 126, 114, 26, 69, 220, 13, 21, 40, 206, 51, 100, 131, 163, 119, 78, 161,
];

struct Trial {
    session: TorrentSession,
    read_bytes: usize,
    written: usize,
    tamper: bool,
}

impl Trial {
    fn new(meta: &[u8], queue: usize) -> Self {
        let mut trial = Self {
            session: TorrentSession::open(queue, meta).expect("test torrent"),
            read_bytes: 0,
            written: 0,
            tamper: false,
        };
        trial.settle();
        assert_eq!(trial.session.request_read(1, 0, 1), Err(NativeError::Busy));
        trial
    }

    fn selected(width: usize, bytes: usize, queue: usize) -> Self {
        let count = bytes.div_ceil(width);
        let mut meta = format!(
            "d4:infod6:lengthi{bytes}e4:name1:x12:piece lengthi{width}e6:pieces{}:",
            count * DIGEST.len()
        )
        .into_bytes();
        meta.extend(DIGEST.repeat(count));
        meta.extend(b"ee");
        let mut trial = Self::new(&meta, queue);
        trial.session.select(&[true]).expect("enable");
        assert!(matches!(
            trial.settle().priorities,
            Priorities::Confirmed | Priorities::Surveyed
        ));
        trial
    }

    fn tick(&mut self) -> Result<TorrentLayout, NativeError> {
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

    fn settle(&mut self) -> TorrentLayout {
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

    fn supply(&mut self, index: u32) {
        self.session
            .submit_piece(index, &vec![b'x'; MAX])
            .expect("whole piece");
        self.settle();
        assert_eq!(self.session.have(index), Ok(true));
    }
}

#[test]
fn two_real_four_mib_reads_fill_the_budget_and_one_extra_byte_waits() {
    assert_eq!(MAX_READ_BYTES, 2 * MAX);
    let mut t = Trial::selected(MAX, MAX_READ_BYTES + 1, 64);
    t.supply(0);
    t.supply(1);
    assert_eq!(t.read_bytes, MAX_READ_BYTES);
    for request in 1..=2 {
        let index = (request - 1) as u32;
        t.session.request_read(request, index, 10).expect("issue");
        assert_eq!(t.session.poll_read(request), Ok(None));
        t.session.request_read(request, index, 0).expect("earlier");
    }
    assert_eq!(t.session.request_read(3, 2, 0), Err(NativeError::Busy));
    t.settle();
    assert_eq!(t.session.request_read(3, 2, 0), Err(NativeError::Busy));
    assert_eq!(t.read_bytes, 2 * MAX_READ_BYTES);
    let data = t.session.poll_read(2).expect("read").expect("collected");
    assert_eq!(data.len(), MAX);
    assert!(data.iter().all(|&byte| byte == b'x'));
    t.session.request_read(3, 2, 0).expect("free slot");
    assert_eq!(t.session.poll_read(3), Ok(None));
    let data = t.session.poll_read(1).expect("read").expect("collected");
    assert_eq!(data.len(), MAX);
    assert!(data.iter().all(|&byte| byte == b'x'));
    assert_eq!(t.session.poll_read(2), Err(NativeError::Stale));
    t.session.close().expect("drop pending tail");
    assert_eq!(t.session.poll_read(3), Err(NativeError::Stale));
}

#[test]
fn a_changed_disk_cannot_reuse_the_hash_of_a_previously_accepted_piece() {
    let mut t = Trial::selected(MAX, MAX, 64);
    t.supply(0);
    reject_modified_data(&mut t);
}

#[test]
fn v2_alerts_must_still_match_the_leaves_given_to_the_picker() {
    let mut meta = b"d4:infod9:file treed1:yd0:d6:lengthi16384e11:pieces root32:".to_vec();
    // SHA-256 of a single leaf of 'x'.
    meta.extend([
        21, 54, 196, 34, 195, 28, 201, 136, 52, 117, 157, 112, 133, 205, 163, 148, 163, 81, 10, 3,
        215, 129, 136, 36, 137, 134, 166, 177, 167, 32, 125, 3,
    ]);
    meta.extend(b"eee12:meta versioni2e4:name1:x12:piece lengthi16384ee12:piece layersdee");
    let mut t = Trial::new(&meta, 64);
    t.session.select(&[true]).expect("select");
    t.settle();
    t.session.submit_piece(0, &[b'x'; BLOCK]).expect("submit");
    t.settle();
    assert_eq!(t.session.have(0), Ok(true));
    reject_modified_data(&mut t);
}

fn reject_modified_data(t: &mut Trial) {
    assert!(!t.settle().needs_recheck);
    t.tamper = true;
    t.session.request_read(1, 0, 0).expect("request");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        t.tick()
            .expect("one failed read must not disable the session");
        match t.session.poll_read(1) {
            Err(NativeError::PieceRecheckRequired) => break,
            Ok(None) => assert!(Instant::now() < deadline, "corruption was not observed"),
            other => panic!("unexpected read result {other:?}"),
        }
    }
    assert_eq!(t.session.poll_read(1), Err(NativeError::Stale));
    assert_eq!(t.session.have(0), Ok(false));
    let read_bytes = t.read_bytes;
    let old_piece = vec![b'x'; t.written];
    assert!(t.settle().needs_recheck);
    assert_eq!(
        t.session.submit_piece(0, &old_piece),
        Err(NativeError::PieceRecheckRequired)
    );
    for request in 2..=12 {
        t.session.request_read(request, 0, 0).expect("new id");
        assert_eq!(
            t.session.poll_read(request),
            Err(NativeError::PieceRecheckRequired)
        );
    }
    assert_eq!(t.read_bytes, read_bytes);
    t.session.pause(true).expect("pause remains available");
    let paused = t.settle();
    assert!(paused.paused && paused.needs_recheck);
    assert_eq!(t.session.have(0), Ok(false));
    t.session.reset().expect("retire prior possession");
    // Disk service is intentionally withheld. The reset command alone
    // cannot clear the last observation of damage.
    let pending = t.session.inspect().expect("reset pending");
    assert!(!pending.checked && pending.needs_recheck, "{pending:?}");
    let cleared = t.settle();
    assert!(cleared.checked && !cleared.needs_recheck && cleared.paused);
    assert_eq!(t.session.have(0), Ok(false));
    t.session.select(&[true]).expect("resubmit choice");
    t.settle();
    assert_eq!(t.session.recheck(0, &old_piece), Err(NativeError::Invalid));
    t.session.close().expect("retire healthy worker");
}

#[test]
fn new_ids_are_monotone_but_live_ids_can_update_at_the_slot_limit() {
    assert_eq!(MAX_READ_REQUESTS, 8);
    let mut t = Trial::selected(BLOCK, BLOCK * 9, 64);
    for index in 0..8 {
        t.session
            .request_read(u64::from(index) + 1, index, 9)
            .expect("capacity");
    }
    assert_eq!(t.session.request_read(9, 8, 1), Err(NativeError::Busy));
    assert_eq!(t.session.request_read(1, 1, 1), Err(NativeError::Invalid));
    assert_eq!(t.session.request_read(1, 0, i32::MAX as u32), Ok(()));
    assert_eq!(
        t.session.request_read(1, 0, i32::MAX as u32 + 1),
        Err(NativeError::Invalid)
    );
    assert_eq!(t.session.request_read(1, 0, 0), Ok(()));
    assert_eq!(t.session.cancel_read(1), Ok(()));
    assert_eq!(t.session.request_read(9, 8, 1), Ok(()));
    assert_eq!(t.session.request_read(1, 0, 1), Err(NativeError::Stale));
    t.session.pause(true).expect("withdraw all");
    for request in 1..=9 {
        assert_eq!(t.session.poll_read(request), Err(NativeError::Stale));
    }
    assert!(t.settle().paused);
    t.session.reset().expect("withdraw picker");
    t.settle();
    t.session.select(&[true]).expect("new selection");
    t.settle();
    t.session.pause(false).expect("resume");
    t.settle();
    assert_eq!(t.session.request_read(9, 8, 1), Err(NativeError::Stale));
    assert_eq!(t.session.request_read(10, 8, 1), Ok(()));
}

#[test]
fn changing_selection_retires_deadlines_and_only_intersecting_pieces_are_eligible() {
    let mut meta = b"d4:infod5:filesld6:lengthi16384e4:pathl1:aeed6:lengthi1e4:pathl1:beee\
        4:name1:x12:piece lengthi16384e6:pieces40:"
        .to_vec();
    meta.extend(DIGEST.repeat(2));
    meta.extend(b"ee");
    let mut t = Trial::new(&meta, 64);
    t.session.select(&[true, false]).expect("first slot");
    t.settle();
    assert_eq!(t.session.request_read(1, 1, 0), Err(NativeError::Invalid));
    t.session.request_read(1, 0, 0).expect("selected");
    assert_eq!(t.session.select(&[false, false]), Err(NativeError::Invalid));
    assert_eq!(t.session.poll_read(1), Ok(None));
    t.session.select(&[false, true]).expect("second slot");
    assert_eq!(t.session.poll_read(1), Err(NativeError::Stale));
    t.settle();
    assert_eq!(t.session.request_read(2, 0, 0), Err(NativeError::Invalid));
    assert_eq!(t.session.request_read(2, 1, 0), Ok(()));
    assert_eq!(t.written, 0);
    assert_eq!(t.read_bytes, 0);
}

#[test]
fn an_alert_gap_revokes_every_demand_until_a_fresh_survey_allows_new_ids() {
    let mut t = Trial::selected(BLOCK, BLOCK, 1);
    let before = t.settle().loss_epoch;
    t.session.request_read(1, 0, 10).expect("first request");
    for _ in 0..64 {
        t.session.post_stats().expect("overflow");
    }
    let lost = t.tick().expect("loss notice");
    assert!(!lost.checked && lost.loss_epoch > before);
    assert_eq!(t.session.poll_read(1), Err(NativeError::Stale));
    assert_eq!(t.session.request_read(2, 0, 1), Err(NativeError::Busy));
    assert_eq!(t.settle().priorities, Priorities::Surveyed);
    assert_eq!(t.session.request_read(2, 0, 1), Ok(()));
    assert_eq!(t.session.cancel_read(1), Ok(()));
    assert_eq!(t.session.poll_read(2), Ok(None));
}

#[test]
fn lost_evidence_while_disk_work_is_outstanding_requires_a_fresh_read_after_the_fence() {
    let mut t = Trial::selected(MAX, MAX, 1);
    t.supply(0);
    t.session.request_read(1, 0, 0).expect("read");
    for _ in 0..64 {
        t.session.post_stats().expect("overflow");
    }
    assert!(!t.session.inspect().expect("no disk service").checked);
    assert_eq!(t.session.poll_read(1), Err(NativeError::Stale));
    assert_eq!(t.session.request_read(2, 0, 0), Err(NativeError::Busy));
    t.settle();
    assert_eq!(t.read_bytes, 2 * MAX);
    t.session.request_read(2, 0, 0).expect("fresh request");
    assert_eq!(t.session.poll_read(2), Ok(None));
    t.settle();
    let data = t.session.poll_read(2).expect("read").expect("collected");
    assert_eq!(data.len(), MAX);
    assert!(data.iter().all(|&byte| byte == b'x'));
    assert_eq!(t.read_bytes, 3 * MAX);
}
