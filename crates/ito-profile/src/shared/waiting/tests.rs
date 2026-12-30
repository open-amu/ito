//! Neither a lost reply nor a completed transaction can be reclassified
//! as a refusal because shutdown won a later race.

use super::*;
use crate::{
    ShutdownState,
    fixture::{profile, unscheduled},
};

#[test]
fn late_shutdown_preserves_commit_and_unknown_but_wakes_a_refused_call() {
    for outcome in [
        Ok(()),
        Err(StoreFailure::OutcomeUnknown),
        Err(StoreFailure::Busy),
        Err(StoreFailure::Closed),
    ] {
        let (_temp, client, _) = unscheduled();
        let shared = &client.shared;
        let mut attempts = 0;
        let result = shared.call(|| {
            attempts += 1;
            shared.stop();
            outcome.map_err(ProfileError::from)
        });
        let expected = match outcome {
            Err(StoreFailure::Closed | StoreFailure::Busy) => Err(ProfileError::Closed),
            other => other.map_err(ProfileError::from),
        };
        assert_eq!(result, expected);
        assert_eq!(attempts, 1);
        shared.announcers.join().expect("join");
    }
}

#[test]
fn an_open_profile_preserves_definite_errors_and_does_not_replay_an_uncertain_change() {
    let (_sessions, _temp, host, client) = profile();
    for cause in [
        StoreFailure::Closed,
        StoreFailure::OutcomeUnknown,
        StoreFailure::Unauthorized,
        StoreFailure::OutOfRange,
        StoreFailure::StalePlan,
        StoreFailure::Full,
    ] {
        let mut calls = 0;
        let result = client.shared.call::<()>(|| {
            calls += 1;
            Err(cause.into())
        });
        assert_eq!(result, Err(cause.into()));
        assert_eq!(calls, 1);
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn an_expired_wait_budget_allows_one_attempt_and_never_another() {
    let (_sessions, _temp, host, client) = profile();
    let mut calls = 0;
    let result = client.shared.call_until::<()>(Instant::now(), || {
        calls += 1;
        Err(StoreFailure::Busy.into())
    });
    assert_eq!(result, Err(StoreFailure::Busy.into()));
    assert_eq!(calls, 1);
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
