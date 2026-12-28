//! Retry only observations. Losing a writer or replaying an effect after
//! an uncertain answer would both break the task's ownership.

use super::*;
use crate::fixture::unscheduled;
use ito_ports::store::StoreFailure;
use std::sync::atomic::Ordering;

fn close_unused(shared: &Shared) {
    shared.stop();
    shared.announcers.join().expect("announcers");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn a_busy_or_stale_snapshot_retries_the_read_without_changing_the_task() {
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let before = shared.task(row.task).expect("original");
    let mut errors = [StoreFailure::Busy, StoreFailure::StalePlan].into_iter();
    let observed = reread(shared, || match errors.next() {
        Some(error) => Err(error.into()),
        None => shared.task(row.task),
    });
    assert_eq!(observed, Ok(before.clone()));
    assert_eq!(shared.task(row.task), Ok(before));
    close_unused(shared);
}

#[test]
fn a_terminal_error_or_abandonment_ends_a_read_without_retrying_the_call() {
    let (_temp, client, _row) = unscheduled();
    let shared = &client.shared;
    for cause in [
        StoreFailure::Corrupt,
        StoreFailure::OutcomeUnknown,
        StoreFailure::Busy,
    ] {
        let mut calls = 0;
        let result: Result<(), _> = reread(shared, || {
            calls += 1;
            if cause == StoreFailure::Busy {
                shared.abandoned.store(true, Ordering::Release);
            }
            Err(cause.into())
        });
        assert_eq!(result, Err(cause.into()));
        assert_eq!(calls, 1);
    }
    close_unused(shared);
}
