//! Model independent native replies by request ID. A ready reply can
//! outlive the seek, the authorization or the control that requested it.

use super::*;
use ito_domain::{ByteRange, SelectionKey, Session};
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver, ReadId},
    session::DriverSession,
};
use ito_runtime::{Playback, WorkerError, playback::RangeStatus};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[path = "windows/authority.rs"]
mod authority;
#[path = "windows/budget.rs"]
mod budget;
#[path = "windows/leases.rs"]
mod leases;
#[path = "windows/loss.rs"]
mod loss;
#[path = "windows/owned.rs"]
mod owned;
#[path = "windows/recheck.rs"]
mod recheck;

struct Pieces<'a> {
    t: &'a Trial,
    key: SelectionKey,
    requests: RefCell<Vec<(PieceRequest, u32)>>,
    replies: RefCell<BTreeMap<ReadId, Vec<u8>>>,
    cancellations: RefCell<Vec<PieceRequest>>,
    revoke: Cell<bool>,
    request_error: Cell<Option<StoreFailure>>,
    response_error: Cell<Option<(PieceRequest, StoreFailure)>>,
    cancel_error: Cell<Option<StoreFailure>>,
}

impl<'a> Pieces<'a> {
    fn new(t: &'a Trial, selection: Selection) -> Self {
        let key = selection.key();
        verify_selection(
            &t.host,
            &t.root,
            &t.driver,
            t.request(2),
            t.input(selection),
            Ok,
        );
        Self {
            t,
            key,
            requests: RefCell::default(),
            replies: RefCell::default(),
            cancellations: RefCell::default(),
            revoke: Cell::default(),
            request_error: Cell::default(),
            response_error: Cell::default(),
            cancel_error: Cell::default(),
        }
    }

    fn playback(&self) -> Playback<'_, ito_sqlite::SqliteStore, Root, Self> {
        let t = self.t;
        t.host
            .files(&t.root)
            .playback(
                t.client.scope,
                t.binding.attempt.execution.task,
                self.key,
                self,
            )
            .expect("playback")
    }
    fn reply(&self, request: PieceRequest, data: &[u8]) {
        self.replies
            .borrow_mut()
            .insert(request.read_id, data.to_vec());
    }
}

impl DriverSession for Pieces<'_> {
    fn session(&self) -> Session {
        self.t.host.session
    }
}
impl PlaybackDriver for Pieces<'_> {
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        assert_eq!(request.binding, self.t.binding);
        assert_eq!(request.selection, self.key);
        assert!((1..=30000).contains(&deadline_ms));
        self.requests.borrow_mut().push((request, deadline_ms));
        self.request_error.take().map_or(Ok(()), Err)
    }
    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        if self.revoke.replace(false) {
            self.t
                .host
                .store
                .revoke(self.t.client.scope.principal)
                .expect("revoke during handoff");
        }
        if let Some((target, cause)) = self.response_error.get()
            && target == request
        {
            self.response_error.set(None);
            return Err(cause);
        }
        Ok(self.replies.borrow_mut().remove(&request.read_id))
    }
    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure> {
        self.cancellations.borrow_mut().push(request);
        self.cancel_error.take().map_or(Ok(()), Err)
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}
fn gap(start: u64, end: u64) -> ByteRange {
    ByteRange::new(start, end).expect("gap")
}

#[test]
fn readers_share_the_earliest_deadline_and_only_the_last_cancellation_withdraws_a_piece() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let totals = t.db.totals();
    let mut playback = driver.playback();
    let a = playback.open(file(7)).expect("first");
    let b = playback.open(file(7)).expect("second");
    let first = playback.seek(a, 1, 2, deadline()).expect("seek");
    assert_eq!(playback.poll(first), Ok(RangeStatus::Waiting(gap(1, 3))));
    let second = playback
        .seek(b, 0, 4, Instant::now() + Duration::from_secs(5))
        .expect("earlier");
    assert_eq!(playback.poll(second), Ok(RangeStatus::Waiting(gap(0, 4))));
    let [(original, late), (updated, early)] = driver.requests.borrow()[..] else {
        panic!("one update")
    };
    assert_eq!(original, updated);
    assert!(early < late);
    playback.cancel(second).expect("cancel second");
    assert!(driver.cancellations.borrow().is_empty());
    assert!(matches!(playback.poll(first), Ok(RangeStatus::Waiting(_))));
    assert_eq!(driver.requests.borrow()[2].0, original);
    assert!(driver.requests.borrow()[2].1 > early);
    playback.close_reader(a).expect("last reader");
    assert_eq!(&*driver.cancellations.borrow(), &[original]);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn seeking_to_the_same_piece_never_hands_a_late_reply_to_a_new_generation() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let old = playback.seek(reader, 0, 2, deadline()).expect("old");
    assert!(matches!(playback.poll(old), Ok(RangeStatus::Waiting(_))));
    let obsolete = driver.requests.borrow()[0].0;
    let new = playback.seek(reader, 1, 3, deadline()).expect("seek");
    assert_eq!(playback.poll(old), Err(StoreFailure::StalePlan.into()));
    assert_eq!(playback.cancel(old), Err(StoreFailure::StalePlan.into()));
    driver.reply(obsolete, b"BAD!");
    assert_eq!(playback.poll(new), Ok(RangeStatus::Waiting(gap(1, 4))));
    let current = driver.requests.borrow()[1].0;
    assert!(current.read_id > obsolete.read_id);
    driver.reply(current, b"abcd");
    assert_eq!(playback.poll(new), Ok(RangeStatus::Ready(b"bcd")));
    assert_eq!(driver.replies.borrow().len(), 1);
    assert_eq!(driver.cancellations.borrow().as_slice(), &[obsolete]);
}

#[test]
fn a_short_final_piece_can_arrive_first_but_only_a_complete_window_is_delivered() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let ticket = playback.seek(reader, 2, 3, deadline()).expect("two pieces");
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::Waiting(gap(2, 4))));
    let [(left, _), (right, _)] = driver.requests.borrow()[..] else {
        panic!("two pieces")
    };
    driver.reply(right, b"e");
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::Waiting(gap(2, 4))));
    driver.reply(left, b"abcd");
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::Ready(b"cde")));
    let expired = playback
        .seek(reader, 1, 4, Instant::now())
        .expect("timeout");
    assert_eq!(playback.poll(expired), Ok(RangeStatus::TimedOut(gap(1, 4))));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(driver.requests.borrow().len(), 2);
}
