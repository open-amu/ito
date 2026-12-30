//! Keep the worker's sender alive past cancellation and timeout. Neither
//! interruption can rely on the worker noticing a disconnected caller.

use super::*;
use crate::{ShutdownState, fixture::profile};
use std::sync::mpsc::{TrySendError, sync_channel};

const WAIT: Duration = Duration::from_secs(30);
const PROMPT: Duration = Duration::from_secs(2);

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
    let (send, pending) = sync_channel(1);
    let reader = PlaybackReader::new(&app.shared, &wake, send);
    let (done, wait) = sync_channel(1);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = [9];
            let result = reader.read_at(0, &mut byte, WAIT);
            done.send((result, byte)).expect("interrupted");
        });
        let request = pending.recv_timeout(WAIT).expect("worker took request");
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
    let (send, pending) = sync_channel(1);
    let reader = PlaybackReader::new(&app.shared, &wake, send);
    let mut byte = [9];
    assert_eq!(
        reader.read_at(0, &mut byte, Duration::from_millis(1)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(byte, [9]);
    assert_eq!(
        reader.read_at(0, &mut byte, WAIT),
        Err(ProfileError::Storage(StoreFailure::Busy))
    );
    let expired = pending.recv_timeout(WAIT).expect("previous request");
    thread::scope(|scope| {
        let current = scope.spawn(|| reader.read_at(1, &mut byte, WAIT));
        let next = pending.recv_timeout(WAIT).expect("new request");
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
