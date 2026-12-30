//! A periodic task review controls idle cleanup. Only the runtime's own
//! grant checks authorize a seek or delivery.

use super::*;

#[test]
fn review_defers_on_busy_but_a_changed_intent_or_lost_authorization_closes_the_group() {
    let (_, task, _) = crate::fixture::confirmed(1);
    let expected = task.control_version();
    let paused = task.pause(task.execution().task, expected).expect("pause");
    assert_eq!(current(Ok(task), expected), Ok(true));
    assert_eq!(current(Ok(paused), expected), Ok(false));
    for error in [
        ProfileError::Closed,
        ProfileError::Missing,
        StoreFailure::Unauthorized.into(),
    ] {
        assert_eq!(current(Err(error), expected), Ok(false));
    }
    let corrupt = ProfileError::Storage(StoreFailure::Corrupt);
    assert_eq!(current(Err(corrupt.clone()), expected), Err(corrupt));
    assert_eq!(current(Err(StoreFailure::Busy.into()), expected), Ok(true));
}
