//! Keep the worker's sender alive past cancellation and timeout. Neither
//! interruption can rely on the worker noticing a disconnected caller.

use super::*;
use crate::{ShutdownState, fixture::profile};
use reader::Requests;
use std::sync::mpsc::{TrySendError, sync_channel};

const WAIT: Duration = Duration::from_secs(30);
const PROMPT: Duration = Duration::from_secs(2);

fn stalled_reader(
    app: &ProfileClient,
    wake: &Arc<PlaybackWake>,
) -> (PlaybackReader, Arc<Requests>) {
    let group = Group {
        direct: false,
        task: TaskId::new(1).expect("task"),
        scope: app.scope,
        selection: SelectionKey {
            manifest_id: ito_domain::ManifestId::new(1).expect("manifest"),
            selection_version: ito_domain::SelectionVersion::INITIAL,
        },
        control_version: ControlVersion::INITIAL,
    };
    let lease = Requests::new(wake);
    let reader = PlaybackReader::new(
        &app.shared,
        group,
        ReaderFile::Playback(FileId::new(1).expect("file")),
        reader::ReaderLease::new(lease.clone(), false),
    );
    (reader, lease)
}

#[test]
fn cancelling_a_stalled_reader_returns_before_the_worker_releases_the_lease() {
    stalled(true);
}

#[test]
fn ending_a_playback_group_wakes_even_a_stalled_reader_before_join() {
    stalled(false);
}

fn stalled(cancel: bool) {
    let (_sessions, _temp, host, app) = profile();
    let wake = Arc::new(PlaybackWake::default());
    let (reader, pending) = stalled_reader(&app, &wake);
    let (done, wait) = sync_channel(1);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = [9];
            let result = reader.read_at(0, &mut byte, WAIT);
            done.send((result, byte)).expect("interrupted");
        });
        wake.take(false, WAIT).expect("worker woken");
        let request = pending.take().expect("worker took request");
        let expected = if cancel {
            reader.cancel();
            assert!(!wake.is_closed());
            ProfileError::Cancelled
        } else {
            wake.close();
            ProfileError::ReaderClosed
        };
        assert_eq!(
            wait.recv_timeout(PROMPT).expect("no worker reply needed"),
            (Err(expected), [9])
        );
        assert!(matches!(
            request.reply.try_send(Ok(None)),
            Err(TrySendError::Disconnected(_))
        ));
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(
        reader.read_at(0, &mut [0], Duration::ZERO),
        Err(ProfileError::Closed)
    );
}

#[test]
fn a_timed_out_reply_cannot_reach_the_call_that_replaced_it() {
    let (_sessions, _temp, host, app) = profile();
    let wake = Arc::new(PlaybackWake::default());
    let (reader, pending) = stalled_reader(&app, &wake);
    let mut byte = [9];
    assert_eq!(
        reader.read_at(0, &mut byte, Duration::from_millis(1)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(byte, [9]);
    assert_eq!(
        reader.read_at(2, &mut byte, Duration::from_millis(1)),
        Ok(ReadStatus::TimedOut)
    );
    wake.take(false, WAIT).expect("coalesced wake");
    let expired = pending.take().expect("previous request");
    assert_eq!(expired.offset, 2);
    thread::scope(|scope| {
        let current = scope.spawn(|| reader.read_at(1, &mut byte, WAIT));
        wake.take(false, WAIT).expect("new wake");
        let next = pending.take().expect("new request");
        assert_eq!(next.offset, 1);
        assert!(matches!(
            expired.reply.try_send(Ok(None)),
            Err(TrySendError::Disconnected(_))
        ));
        reader.cancel();
        assert_eq!(
            current.join().expect("new caller"),
            Err(ProfileError::Cancelled)
        );
    });
    assert_eq!(byte, [9]);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_full_queue_discards_expired_opens_before_refusing_the_next_call() {
    let wake = PlaybackWake::default();
    let file = FileId::new(1).expect("file");
    let now = std::time::Instant::now();
    let expired = (0..wake::OPEN_LIMIT)
        .map(|_| {
            wake.open(ReaderFile::Playback(file), now, None)
                .expect("slot")
        })
        .collect::<Vec<_>>();
    let current = wake
        .open(ReaderFile::Playback(file), now + WAIT, None)
        .expect("new open");
    let opens = wake.take(true, Duration::ZERO).expect("one live request");
    assert_eq!(opens.len(), 1);
    for open in expired {
        assert_eq!(
            open.result.recv().expect("expired").err(),
            Some(ProfileError::Storage(StoreFailure::Busy))
        );
    }
    wake.close();
    assert_eq!(
        current
            .result
            .recv_timeout(PROMPT)
            .expect("interrupted")
            .err(),
        Some(ProfileError::ReaderClosed)
    );
    drop(current);
    assert!(matches!(
        opens[0].reply.try_send(Ok(Requests::new(&Arc::default()))),
        Err(TrySendError::Disconnected(_))
    ));
}

#[test]
fn a_handoff_retries_queued_and_in_flight_opens_under_their_original_deadlines() {
    let wake = PlaybackWake::default();
    let file = FileId::new(1).expect("file");
    let open = || {
        wake.open(
            ReaderFile::Playback(file),
            std::time::Instant::now() + WAIT,
            None,
        )
        .expect("queued")
    };
    let first = open();
    let batch = wake.take(false, WAIT).expect("admitted");
    let second = open();
    wake.finish(StoreFailure::Busy);
    wake.close();
    for pending in [second, first] {
        assert_eq!(
            pending.result.recv_timeout(PROMPT).expect("handoff").err(),
            Some(ProfileError::Storage(StoreFailure::Busy))
        );
    }
    drop(batch);
}
