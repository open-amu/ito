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
fn rebuilding_controls_rejects_impossible_versions_and_cannot_wrap_revisions() {
    let initial = ControlVersion::INITIAL;
    let second = ControlVersion::new(2).expect("second");
    let task = new_task();
    let invalid = Err(TransitionError::InvalidControlHistory);
    for (start, current, desired) in [
        (initial, initial, Desired::Removed),
        (initial, initial, Desired::Paused),
        (initial, second, Desired::Paused),
        (second, second, Desired::Run),
    ] {
        assert_eq!(
            task.clone().rebuild_control(start, current, desired, 0, 0),
            invalid
        );
    }
    let sent = Task::rebuild_dispatch(task.download(), binding(&task).attempt, Revision::MAX)
        .expect("last revision");
    assert_eq!(
        sent.clone()
            .rebuild_control(second, second, Desired::Run, 1, 1),
        invalid,
    );
    assert_eq!(
        sent.rebuild_control(initial, second, Desired::Paused, 1, 0),
        Err(TransitionError::VersionExhausted)
    );
}

#[test]
fn version_changes_unrelated_to_pause_do_not_invert_intent() {
    let task = new_task();
    let second = ControlVersion::new(2).expect("unrelated change");
    let fourth = ControlVersion::new(4).expect("another change and pause");
    let running = task
        .clone()
        .rebuild_control(ControlVersion::INITIAL, second, Desired::Run, 0, 0)
        .expect("a control can leave run intent unchanged");
    let sent = running
        .dispatch(binding(&running).attempt)
        .expect("dispatch");
    let replay =
        Task::rebuild_dispatch(task.download(), binding(&running).attempt, sent.revision())
            .expect("replay");
    assert_eq!(
        replay
            .clone()
            .rebuild_control(second, second, Desired::Run, 0, 0),
        Ok(sent)
    );
    let paused = replay
        .clone()
        .rebuild_control(second, fourth, Desired::Paused, 1, 0)
        .expect("pause");
    assert_eq!(paused.desired(), Desired::Paused);
    assert_eq!(paused.control_version(), fourth);
    assert_eq!(paused.revision().get(), 5);
    for (pauses, resumes) in [(0, 1), (2, 0), (u64::MAX, 1), (2, 1)] {
        assert_eq!(
            replay
                .clone()
                .rebuild_control(second, fourth, Desired::Paused, pauses, resumes),
            Err(TransitionError::InvalidControlHistory)
        );
    }
}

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
