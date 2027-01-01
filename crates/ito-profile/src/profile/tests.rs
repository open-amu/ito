//! The host can share one shutdown across threads without lending its
//! coordinator to a caller that might time out.

mod admission;
mod roots;

use crate::{
    ProfileError, ShutdownState,
    fixture::{eventually, profile},
};
use std::{sync::atomic::Ordering, thread, time::Duration};

#[test]
fn a_short_shutdown_can_time_out_while_another_caller_waits_for_the_same_clean_result() {
    let (_sessions, _temp, host, client) = profile();
    // Certification needs the root after all admission and session work ends.
    // Keep that barrier closed until the second caller has returned.
    let root = host.shared.roots.lock().expect("hold certification");
    thread::scope(|threads| {
        let long = threads.spawn(|| host.shutdown(Duration::from_secs(10)));
        eventually(|| {
            matches!(
                *host.coordinator.lock().expect("coordinator"),
                super::CoordinatorState::Waiting
            )
        });
        assert_eq!(
            client.resume(crate::TaskId::new(1).expect("task"), None),
            Err(ProfileError::Closed)
        );
        assert_eq!(
            host.shutdown(Duration::from_millis(10)),
            Ok(ShutdownState::TimedOut)
        );
        assert!(!long.is_finished());
        drop(root);
        let retry = threads.spawn(|| host.shutdown(Duration::from_secs(10)));
        assert_eq!(long.join().expect("long wait"), Ok(ShutdownState::Clean));
        assert_eq!(retry.join().expect("retry"), Ok(ShutdownState::Clean));
    });
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::Clean));
}

#[test]
fn dropping_an_unfinished_shutdown_still_signals_abandonment() {
    let (_sessions, _temp, host, client) = profile();
    let root = client.shared.roots.lock().expect("hold certification");
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert!(!client.shared.abandoned.load(Ordering::Acquire));
    drop(host);
    assert!(client.shared.abandoned.load(Ordering::Acquire));
    assert_eq!(
        client.resume(crate::TaskId::new(1).expect("task"), None),
        Err(ProfileError::Closed)
    );
    drop(root);
    eventually(|| client.shared.failure.lock().expect("failure").is_some());
}

#[test]
fn shutdown_after_admission_returns_profile_closed_for_a_refused_request() {
    let (_sessions, _temp, host, client) = profile();
    *client.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
        assert_eq!(
            host.shutdown(Duration::from_secs(10)),
            Ok(ShutdownState::Clean)
        );
    }));
    assert_eq!(
        client.resume(crate::TaskId::new(1).expect("task"), None),
        Err(ProfileError::Closed)
    );
}
