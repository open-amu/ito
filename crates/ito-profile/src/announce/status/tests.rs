//! A skipped slot gives no new evidence. One healthy endpoint can
//! sustain discovery even while another repeatedly times out.

use super::*;
use ito_ports::{network::TrackerEvent, store::StoreFailure};
use std::{num::NonZeroU16, time::Duration};

const FIRST: TrackerSlot = TrackerSlot::Initial(NonZeroU16::MIN);

fn success() -> AnnounceProgress {
    AnnounceProgress::Sent {
        event: TrackerEvent::Started,
        offered: 4,
        after: Duration::from_secs(1800),
    }
}

#[test]
fn an_interval_wait_is_separate_from_a_failure_or_a_regular_deferral() {
    let status = AnnounceStatus::default();
    let second = TrackerSlot::Metadata(NonZeroU16::MIN);
    let waiting = Ok(AnnounceProgress::WaitingForInterval(Duration::from_secs(1)));
    let ordinary = Ok(AnnounceProgress::Deferred(Duration::from_secs(900)));
    status.record(FIRST, &ordinary);
    assert_eq!(status.blocker(), None);
    status.record(FIRST, &waiting);
    status.record(second, &ordinary);
    assert_eq!(status.blocker(), Some(TaskBlocker::TrackerInterval));
    assert_eq!(
        TaskBlocker::TrackerInterval.action(),
        crate::TaskAction::Wait
    );
    status.locked();
    assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
    status.authenticated();
    status.record(FIRST, &ordinary);
    assert_eq!(status.blocker(), None);
    status.record(FIRST, &waiting);
    status.record(second, &Err(WorkerError::Tracker(TrackerError::Timeout)));
    assert_eq!(status.blocker(), Some(TaskBlocker::Tracker));
    status.record(second, &Ok(success()));
    assert_eq!(status.blocker(), None);
}

#[test]
fn a_second_tracker_timing_out_does_not_hide_success_on_the_current_route() {
    for second in [
        TrackerSlot::Initial(NonZeroU16::new(2).expect("second tracker")),
        TrackerSlot::Metadata(NonZeroU16::MIN),
    ] {
        let status = AnnounceStatus::default();
        let timeout = Err(WorkerError::Tracker(TrackerError::Timeout));
        status.record(FIRST, &Ok(success()));
        status.record(second, &timeout);
        assert_eq!(status.blocker(), None, "{second:?}");
        for remaining in (1..=1800).rev() {
            let deferred = Ok(AnnounceProgress::Deferred(Duration::from_secs(remaining)));
            status.record(FIRST, &deferred);
            status.record(second, &deferred);
            assert_eq!(status.blocker(), None);
        }
        status.locked();
        assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
        status.authenticated();
        assert_eq!(status.blocker(), None);
        status.record(FIRST, &timeout);
        assert_eq!(status.blocker(), Some(TaskBlocker::Tracker));
        status.record(second, &Ok(success()));
        status.record(FIRST, &timeout);
        assert_eq!(status.blocker(), None);
    }
}

#[test]
fn a_policy_exclusion_or_local_contention_is_not_a_failed_announcement() {
    for cause in [
        WorkerError::Tracker(TrackerError::Forbidden),
        WorkerError::Tracker(TrackerError::Busy),
        StoreFailure::Busy.into(),
        StoreFailure::StalePlan.into(),
    ] {
        let status = AnnounceStatus::default();
        let ignored = Err(cause);
        status.record(FIRST, &ignored);
        assert_eq!(status.blocker(), None);
        status.record(FIRST, &Ok(success()));
        status.record(FIRST, &ignored);
        assert_eq!(status.blocker(), None);
        status.record(FIRST, &Err(WorkerError::Tracker(TrackerError::Rejected)));
        status.record(FIRST, &ignored);
        assert_eq!(status.blocker(), Some(TaskBlocker::Tracker));
    }
}

#[test]
fn deferred_cancelled_and_skipped_attempts_preserve_each_previous_report() {
    for failed in [false, true] {
        for locked in [false, true] {
            let status = AnnounceStatus::default();
            if failed {
                status.record(FIRST, &Err(WorkerError::Tracker(TrackerError::Rejected)));
            }
            if locked {
                status.locked();
            }
            let previous = failed.then_some(TaskBlocker::Tracker);
            let visible = locked.then_some(TaskBlocker::Keys).or(previous);
            for result in [
                Ok(AnnounceProgress::Deferred(Duration::from_secs(90))),
                Err(WorkerError::Tracker(TrackerError::Cancelled)),
                Err(StoreFailure::Closed.into()),
            ] {
                status.record(FIRST, &result);
                assert_eq!(status.blocker(), visible);
            }
            if locked {
                status.record(FIRST, &Err(StoreFailure::Busy.into()));
                status.record(
                    FIRST,
                    &Err(WorkerError::Tracker(TrackerError::KeyUnavailable)),
                );
                assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
            }
            status.authenticated();
            assert_eq!(status.blocker(), previous);
            status.record(FIRST, &Err(WorkerError::Tracker(TrackerError::Timeout)));
            assert_eq!(status.blocker(), Some(TaskBlocker::Tracker));
            status.record(
                FIRST,
                &Ok(AnnounceProgress::Sent {
                    event: TrackerEvent::Started,
                    offered: 0,
                    after: Duration::from_secs(90),
                }),
            );
            assert_eq!(status.blocker(), None);
        }
    }
}

#[test]
fn a_tracker_key_error_outranks_subsequent_failures_until_authentication() {
    let status = AnnounceStatus::default();
    status.record(
        FIRST,
        &Err(WorkerError::Tracker(TrackerError::KeyUnavailable)),
    );
    status.record(FIRST, &Err(WorkerError::Tracker(TrackerError::Unavailable)));
    assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
    status.authenticated();
    assert_eq!(status.blocker(), None);
}

#[test]
fn unavailable_trust_survives_other_failures_but_a_working_source_clears_the_blocker() {
    let other = TrackerSlot::Metadata(NonZeroU16::MIN);
    for (first, second) in [(FIRST, other), (other, FIRST)] {
        let status = AnnounceStatus::default();
        status.record(
            first,
            &Err(WorkerError::Tracker(TrackerError::TrustUnavailable)),
        );
        status.record(second, &Err(WorkerError::Tracker(TrackerError::Timeout)));
        assert_eq!(status.blocker(), Some(TaskBlocker::TrackerTrust));
        status.locked();
        assert_eq!(status.blocker(), Some(TaskBlocker::Keys));
        status.authenticated();
        status.record(second, &Ok(success()));
        assert_eq!(status.blocker(), None);
    }
}
