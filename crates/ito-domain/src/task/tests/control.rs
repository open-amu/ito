//! Only fresh changes to a live intent advance both versions.

use crate::{ControlVersion, Desired, Revision, Task, TaskId, TransitionError};

use super::{binding, new_task};

#[test]
fn version_checks_precede_repeated_target_checks() {
    let task = new_task();
    let id = task.execution().task;
    let old = task.control_version();
    assert_eq!(task.resume(id, old), Err(TransitionError::UnchangedIntent));
    assert_eq!(
        task.pause(TaskId::new(2).expect("another task"), old),
        Err(TransitionError::TaskMismatch)
    );
    let paused = task.pause(id, old).expect("live pause");
    assert_eq!(
        paused.pause(id, old),
        Err(TransitionError::VersionConflict {
            expected: old,
            actual: paused.control_version()
        })
    );
    assert_eq!(
        paused.pause(id, paused.control_version()),
        Err(TransitionError::UnchangedIntent)
    );
    let running = paused.resume(id, paused.control_version()).expect("resume");
    assert_eq!(running.creation(), task.creation());
    assert_eq!(running.execution(), task.execution());
    assert_eq!(running.control_version().get(), 3);
    assert_eq!(running.revision().get(), 3);
}

#[test]
fn resume_cannot_lift_a_recovery_hold_or_authorize_redelivery() {
    let task = new_task();
    let id = task.execution().task;
    let attempt = binding(&task).attempt;
    let frozen = task.freeze_after_restore().expect("inherited");
    let dispatched = task.dispatch(attempt).expect("in flight");
    let uncertain = dispatched.mark_uncertain(attempt).expect("unknown");
    for before in [frozen, dispatched, uncertain] {
        let paused = before.pause(id, before.control_version()).expect("pause");
        let resumed = paused.resume(id, paused.control_version()).expect("resume");
        assert_eq!(resumed.is_frozen(), before.is_frozen());
        assert_eq!(resumed.creation(), before.creation());
        assert_eq!(resumed.dispatch(attempt), Err(TransitionError::NotReady));
    }
}

#[test]
fn restoring_controls_rejects_impossible_versions_and_cannot_wrap_revisions() {
    let initial = ControlVersion::INITIAL;
    let second = ControlVersion::new(2).expect("second");
    let task = new_task();
    let invalid = Err(TransitionError::InvalidControlHistory);
    for (start, current, desired) in [
        (initial, initial, Desired::Removed),
        (initial, initial, Desired::Paused),
        (initial, second, Desired::Run),
        (second, second, Desired::Run),
    ] {
        assert_eq!(
            task.clone().restore_control(start, current, desired),
            invalid
        );
    }
    let sent = Task::restore_dispatch(task.download(), binding(&task).attempt, Revision::MAX)
        .expect("last revision");
    assert_eq!(
        sent.clone().restore_control(second, second, Desired::Run),
        invalid,
    );
    assert_eq!(
        sent.restore_control(initial, second, Desired::Paused),
        Err(TransitionError::VersionExhausted)
    );
}
