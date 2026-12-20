//! Control replies can change observations only for a verified writer lifetime.

use super::{binding, new_task};
use crate::TransitionError;

#[test]
fn only_the_complete_binding_key_can_change_a_writer_observation() {
    let task = new_task();
    let writer = binding(&task);
    let bound = task
        .dispatch(writer.attempt)
        .expect("sent")
        .bind(writer)
        .expect("bound")
        .0;
    let mut wrong = writer;
    wrong.attempt.number = crate::Attempt::new(writer.attempt.number.get() + 1).expect("wrong");
    assert_eq!(bound.writers().binding_paused(wrong), None);
    assert_eq!(
        bound.observed_pause(wrong, true),
        Err(TransitionError::NotReady)
    );
    let held = bound.freeze_after_restore().expect("hold");
    assert_eq!(held.writers().binding_paused(writer), None);
    assert_eq!(
        held.verify_restore(&[wrong]),
        Err(TransitionError::UnexpectedAttempt)
    );
    assert_eq!(
        held.verify_restore(&[writer, writer]),
        Err(TransitionError::UnexpectedAttempt)
    );
    let verified = held.verify_restore(&[writer]).expect("independent pause");
    assert!(verified.writers().all_paused());
    assert_eq!(verified.writers().binding_paused(writer), Some(true));
    assert_eq!(
        verified.observed_pause(writer, true),
        Err(TransitionError::NotReady)
    );
}
