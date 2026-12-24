//! The host observes a latch, never a count of verified pieces.

use super::{DriverError, Duration, Progress};
use std::sync::mpsc::sync_channel;

#[test]
fn hints_survive_registration_before_wait_and_coalesce_without_blocking_the_owner() {
    let mut progress = Progress::default();
    progress.notify();
    let mut host = progress.subscribe().expect("register");
    assert_eq!(host.wait(Duration::ZERO), Ok(false));
    for _ in 0..100 {
        progress.notify();
    }
    assert_eq!(host.wait(Duration::ZERO), Ok(true));
    assert_eq!(host.wait(Duration::ZERO), Ok(false));
    progress.notify();
    assert_eq!(host.wait(Duration::ZERO), Ok(true));
}

#[test]
fn a_second_host_cannot_replace_the_first_and_new_hosts_never_inherit_hints() {
    let mut progress = Progress::default();
    let mut host = progress.subscribe().expect("first host");
    progress.notify();
    assert!(matches!(progress.subscribe(), Err(DriverError::Pending)));
    assert_eq!(host.wait(Duration::ZERO), Ok(true));
    progress.notify();
    drop(host);
    let mut fresh = progress.subscribe().expect("new host");
    assert_eq!(fresh.wait(Duration::ZERO), Ok(false));
    drop(fresh);
    progress.notify();
    assert!(progress.0.is_none());
}

#[test]
fn retirement_overrides_even_a_pending_hint_and_never_wakes_a_retired_host_again() {
    for queued in [true, false] {
        let mut progress = Progress::default();
        let mut old = progress.subscribe().expect("host");
        if queued {
            progress.notify();
        }
        progress.close();
        assert_eq!(old.wait(Duration::ZERO), Err(DriverError::Closed));
        let mut new = progress.subscribe().expect("replacement");
        progress.notify();
        assert_eq!(old.wait(Duration::ZERO), Err(DriverError::Closed));
        assert_eq!(new.wait(Duration::ZERO), Ok(true));
    }
}

#[test]
fn dropping_the_owner_disconnects_a_concurrent_waiter_without_a_final_pump() {
    let mut progress = Progress::default();
    let mut host = progress.subscribe().expect("host");
    let (ready, registered) = sync_channel(0);
    std::thread::scope(|scope| {
        let wait = scope.spawn(move || {
            ready.send(()).expect("host ready");
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "host stayed connected"
                );
                match host.wait(Duration::MAX) {
                    Ok(false) => continue,
                    result => break result,
                }
            }
        });
        registered.recv().expect("registered");
        drop(progress);
        assert_eq!(wait.join().expect("host"), Err(DriverError::Closed));
    });
}
