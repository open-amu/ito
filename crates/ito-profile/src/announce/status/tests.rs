//! A skipped slot and a cancelled call give no new evidence. Only a
//! successful response clears the last failure on this route.

use super::*;
use ito_ports::{network::TrackerEvent, store::StoreFailure};
use std::time::Duration;

fn tracker(cause: TrackerError) -> ProfileError {
    WorkerError::Tracker(cause).into()
}

#[test]
fn deferred_cancelled_and_skipped_attempts_preserve_each_previous_report() {
    for failed in [false, true] {
        for locked in [false, true] {
            let status = AnnounceStatus::default();
            if failed {
                status.record(Err(tracker(TrackerError::Rejected)));
            }
            if locked {
                status.record(Err(SourceError::KeyUnavailable.into()));
            }
            let previous = failed.then_some(TaskBlocker::Tracker);
            let visible = locked.then_some(TaskBlocker::Keys).or(previous);
            for result in [
                Ok(None),
                Ok(Some(AnnounceProgress::Deferred(Duration::from_secs(90)))),
                Err(tracker(TrackerError::Cancelled)),
                Err(ProfileError::Closed),
            ] {
                status.record(result);
                assert_eq!(status.blocker(), visible);
            }
            if locked {
                status.record(Err(StoreFailure::Busy.into()));
                status.record(Err(tracker(TrackerError::KeyUnavailable)));
                assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
            }
            status.authenticated();
            assert_eq!(status.blocker(), previous);
            status.record(Err(tracker(TrackerError::Timeout)));
            assert_eq!(status.blocker(), Some(TaskBlocker::Tracker));
            status.record(Ok(Some(AnnounceProgress::Sent {
                event: TrackerEvent::Started,
                offered: 0,
                after: Duration::from_secs(90),
            })));
            assert_eq!(status.blocker(), None);
        }
    }
}

#[test]
fn a_tracker_key_error_outranks_subsequent_failures_until_authentication() {
    let status = AnnounceStatus::default();
    status.record(Err(tracker(TrackerError::KeyUnavailable)));
    status.record(Err(tracker(TrackerError::Unavailable)));
    assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
    status.authenticated();
    assert_eq!(status.blocker(), None);
}
