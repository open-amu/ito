//! A failed sync cannot prevent another member from reaching stable storage.

mod rotation;
#[cfg(windows)]
mod writeback;

use super::{StoreFailure, finish};

#[test]
fn finish_visits_every_member_and_reports_the_first_failure() {
    let mut visited = Vec::new();
    let result = finish(&[0, 1, 2], |&index| {
        visited.push(index);
        match index {
            0 => Err(StoreFailure::OutcomeUnknown),
            1 => Err(StoreFailure::Unauthorized),
            _ => Ok(()),
        }
    });
    assert_eq!(visited, [0, 1, 2]);
    assert_eq!(result, Err(StoreFailure::OutcomeUnknown));
}

#[test]
fn a_full_pin_cannot_hide_an_uncertain_sync_on_another_member() {
    for failures in [
        [StoreFailure::OutputFull, StoreFailure::OutcomeUnknown],
        [StoreFailure::OutcomeUnknown, StoreFailure::OutputFull],
    ] {
        assert_eq!(finish(failures, Err), Err(StoreFailure::OutcomeUnknown));
    }
}
