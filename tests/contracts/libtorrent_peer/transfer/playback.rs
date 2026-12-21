//! Observe the real driver's read IDs without supplying any bytes. Only
//! authorized file intervals can leave a partial or complete transfer.

use super::{FIRST_AVAILABLE, Format, PIECE, Selection, Task, Trial, layout, poll};
use ito_domain::{ByteRange, FileManifest, SelectionKey, Session};
use ito_fs::Root;
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    session::{DriverResolver, DriverSession},
    store::StoreFailure,
};
use ito_runtime::{
    Playback,
    playback::{RangeStatus, ReadTicket},
};
use ito_sqlite::SqliteStore;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};

// Each of these scenarios needs each piece at most once. Repeated requests
// may update an existing deadline, but cannot start a second native read.
struct Reads<'a> {
    trial: &'a Trial,
    key: SelectionKey,
    requests: RefCell<BTreeMap<u32, PieceRequest>>,
}

impl<'a> Reads<'a> {
    fn new(trial: &'a Trial, key: SelectionKey) -> Self {
        Self {
            trial,
            key,
            requests: RefCell::default(),
        }
    }

    fn playback(&self) -> Playback<'_, SqliteStore, Root, Self> {
        let trial = self.trial;
        let task = trial.binding.attempt.execution.task;
        trial
            .host
            .files(&trial.root)
            .playback(trial.client.scope, task, self.key, self)
            .expect("playback")
    }
}

impl DriverSession for Reads<'_> {
    fn session(&self) -> Session {
        self.trial.driver.session()
    }
}

impl PlaybackDriver for Reads<'_> {
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        assert_eq!(request.binding, self.trial.binding);
        assert_eq!(request.selection, self.key);
        self.trial.driver.request_piece(request, deadline_ms)?;
        if let Some(first) = self.requests.borrow_mut().insert(request.index, request) {
            assert_eq!(first, request, "a shared piece must keep its native ID");
        }
        Ok(())
    }

    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        self.trial.driver.poll_piece(request)
    }

    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure> {
        self.trial.driver.cancel_piece(request)
    }
}

pub(crate) fn verify<R: DriverResolver<Driver: PlaybackDriver>>(
    playback: &mut Playback<'_, SqliteStore, Root, R>,
    ticket: ReadTicket,
    expected: &[u8],
) {
    poll("verified interval", || {
        match playback.poll(ticket).expect("read") {
            RangeStatus::Waiting(_) => None,
            RangeStatus::TimedOut(gap) => panic!("missing {gap:?}"),
            RangeStatus::Ready(bytes) => {
                assert_eq!(bytes.len(), expected.len());
                assert_eq!(
                    bytes.iter().zip(expected).position(|(a, b)| a != b),
                    None,
                    "first mismatched playback byte"
                );
                Some(())
            }
        }
    });
}

pub(super) fn partial(trial: &Trial, task: &Task, manifest: &FileManifest, format: Format) {
    let file = format.check_manifest(manifest);
    let offset = manifest.file(file).expect("selected file").offset() as usize;
    let before = trial.storage.database.totals();
    let reads = Reads::new(trial, task.confirmed_selection().expect("effective choice"));
    let mut playback = reads.playback();
    let a = playback.open(file).expect("first reader");
    let b = playback.open(file).expect("second reader");
    let deadline = Instant::now() + Duration::from_secs(20);
    let old = playback.seek(a, 0, 17, deadline).expect("head");
    let other = playback.seek(b, 2, 31, deadline).expect("overlap");
    let gap = ByteRange::new(2, 33).expect("missing interval");
    assert!(matches!(playback.poll(old), Ok(RangeStatus::Waiting(_))));
    assert_eq!(playback.poll(other), Ok(RangeStatus::Waiting(gap)));
    playback
        .cancel(old)
        .expect("leave the other reader waiting");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(31));

    // A sparse hole cannot satisfy a request. The already verified interior
    // piece must still be readable while the other reader waits at the head.
    let start = FIRST_AVAILABLE as usize * PIECE - offset + 7;
    let inner = playback.seek(a, start as i64, 511, deadline).expect("seek");
    assert_eq!(playback.cancel(old), Err(StoreFailure::StalePlan.into()));
    assert_eq!(playback.poll(old), Err(StoreFailure::StalePlan.into()));
    verify(
        &mut playback,
        inner,
        &layout::middle_bytes()[start..start + 511],
    );
    assert_eq!(playback.poll(other), Ok(RangeStatus::Waiting(gap)));
    assert_eq!(reads.requests.borrow().len(), 2);
    playback.close().expect("withdraw the missing piece");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(trial.storage.database.totals(), before);
}

pub(super) fn read_and_drain(trial: &Trial, choice: &Selection, format: Format) {
    let reads = Reads::new(trial, choice.key());
    let before = trial.storage.database.totals();
    let expected = layout::middle_bytes();
    let file = choice.files()[0];
    let mut playback = reads.playback();
    let a = playback.open(file).expect("whole-file reader");
    let b = playback.open(file).expect("overlapping reader");
    let deadline = Instant::now() + Duration::from_secs(20);
    let full = playback
        .seek(a, 0, expected.len() as i64, deadline)
        .expect("all");
    let slice = 11..2 * PIECE + 19;
    let overlap = playback
        .seek(b, slice.start as i64, slice.len() as i64, deadline)
        .expect("across piece boundaries");
    verify(&mut playback, full, &expected);
    verify(&mut playback, overlap, &expected[slice.clone()]);
    assert!(
        reads
            .requests
            .borrow()
            .keys()
            .copied()
            .eq(format.selected_pieces())
    );
    assert_eq!(trial.storage.database.totals(), before);

    let task = trial.binding.attempt.execution.task;
    let files = trial.host.files(&trial.root);
    trial.drain();
    assert_eq!(files.release(task), Ok(false));
    playback.close_reader(a).expect("first reader");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(slice.len()));
    assert_eq!(files.release(task), Ok(false));
    playback.close_reader(b).expect("last reader");
    playback.close().expect("empty playback");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
}
