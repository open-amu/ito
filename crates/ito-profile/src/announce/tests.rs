//! Private writers keep a preferred slot across the complete interval.
//! Public cursors still visit the other authenticated sources.

mod authorization;

use super::*;
use ito_ports::{network::TrackerEvent, store::StoreFailure};
use std::time::Duration;

#[test]
fn only_public_rotation_skips_deferred_busy_or_successful_sites() {
    for result in [
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Started,
            offered: 0,
            after: Duration::from_secs(30),
        }),
        Ok(AnnounceProgress::Deferred(Duration::from_secs(29))),
        Err(WorkerError::Tracker(TrackerError::Cancelled)),
        Err(WorkerError::Tracker(TrackerError::Busy)),
        Err(WorkerError::Tracker(TrackerError::TrustUnavailable)),
        Err(WorkerError::Tracker(TrackerError::RouteUnavailable)),
        Err(WorkerError::Tracker(TrackerError::KeyUnavailable)),
        Err(StoreFailure::Busy.into()),
        Err(StoreFailure::StalePlan.into()),
    ] {
        assert!(!rotate(true, &result));
        assert!(rotate(false, &result));
    }
    for cause in [
        TrackerError::Rejected,
        TrackerError::Malformed,
        TrackerError::Unavailable,
        TrackerError::Timeout,
        TrackerError::ConnectTimeout,
    ] {
        assert!(rotate(true, &Err(WorkerError::Tracker(cause))));
    }
}
