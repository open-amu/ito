//! A failed sync cannot prevent another member from reaching stable storage.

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
