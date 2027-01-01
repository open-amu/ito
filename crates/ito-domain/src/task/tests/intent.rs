//! Only fresh changes to a live intent advance both versions.

use crate::{ControlVersion, Desired, DomainError, Revision, Task, TaskId};

use super::{binding, new_task};

#[test]
fn a_setting_advances_both_versions_without_overflow_or_an_extra_writer() {
    let task = new_task();
    let owner = task.execution().task;
    let changed = task
        .configure_task(owner, task.control_version())
        .expect("setting");
    assert_eq!(changed.writers(), task.writers());
    assert_eq!(changed.execution(), task.execution());
    assert_eq!(changed.revision().get(), task.revision().get() + 1);
    assert_eq!(
        changed.control_version().get(),
        task.control_version().get() + 1
    );
    assert_eq!(
        task.clone().rebuild_intent(
            ControlVersion::INITIAL,
            changed.control_version(),
            Desired::Run,
            0,
            0,
            None,
        ),
        Ok(changed)
    );
    for exhausted in [
        Task {
            revision: Revision::MAX,
            ..task.clone()
        },
        Task {
            control_version: ControlVersion::new(u64::MAX).expect("last"),
            ..task
        },
    ] {
        let before = exhausted.clone();
        assert_eq!(
            exhausted.configure_task(owner, exhausted.control_version()),
            Err(DomainError::VersionExhausted)
        );
        assert_eq!(exhausted, before);
    }
}

#[test]
fn version_checks_precede_repeated_target_checks() {
    let task = new_task();
    let id = task.execution().task;
    let old = task.control_version();
    assert_eq!(task.resume(id, old), Err(DomainError::UnchangedIntent));
    assert_eq!(
        task.pause(TaskId::new(2).expect("another task"), old),
        Err(DomainError::TaskMismatch)
    );
    let paused = task.pause(id, old).expect("live pause");
    assert_eq!(
        paused.pause(id, old),
        Err(DomainError::VersionConflict {
            expected: old,
            actual: paused.control_version()
        })
    );
    assert_eq!(
        paused.pause(id, paused.control_version()),
        Err(DomainError::UnchangedIntent)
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
        assert_eq!(resumed.dispatch(attempt), Err(DomainError::NotReady));
    }
}

#[test]
fn rebuilding_intent_rejects_impossible_versions_and_cannot_wrap_revisions() {
    let initial = ControlVersion::INITIAL;
    let second = ControlVersion::new(2).expect("second");
    let task = new_task();
    let invalid = Err(DomainError::InvalidIntentHistory);
    for (start, current, desired) in [
        (initial, initial, Desired::Removed),
        (initial, initial, Desired::Paused),
        (initial, second, Desired::Paused),
        (second, second, Desired::Run),
    ] {
        assert_eq!(
            task.clone()
                .rebuild_intent(start, current, desired, 0, 0, None),
            invalid
        );
    }
    let sent = Task::rebuild_dispatch(task.download(), binding(&task).attempt, Revision::MAX)
        .expect("last revision");
    assert_eq!(
        sent.clone()
            .rebuild_intent(second, second, Desired::Run, 1, 1, None),
        invalid,
    );
    assert_eq!(
        sent.rebuild_intent(initial, second, Desired::Paused, 1, 0, None),
        Err(DomainError::VersionExhausted)
    );
}

#[test]
fn version_changes_unrelated_to_pause_do_not_invert_intent() {
    let task = new_task();
    let second = ControlVersion::new(2).expect("unrelated change");
    let fourth = ControlVersion::new(4).expect("another change and pause");
    let running = task
        .clone()
        .rebuild_intent(ControlVersion::INITIAL, second, Desired::Run, 0, 0, None)
        .expect("a command can leave run intent unchanged");
    let sent = running
        .dispatch(binding(&running).attempt)
        .expect("dispatch");
    let replay =
        Task::rebuild_dispatch(task.download(), binding(&running).attempt, sent.revision())
            .expect("replay");
    assert_eq!(
        replay
            .clone()
            .rebuild_intent(second, second, Desired::Run, 0, 0, None),
        Ok(sent)
    );
    let paused = replay
        .clone()
        .rebuild_intent(second, fourth, Desired::Paused, 1, 0, None)
        .expect("pause");
    assert_eq!(paused.desired(), Desired::Paused);
    assert_eq!(paused.control_version(), fourth);
    assert_eq!(paused.revision().get(), 5);
    for (pauses, resumes) in [(0, 1), (2, 0), (u64::MAX, 1), (2, 1)] {
        assert_eq!(
            replay
                .clone()
                .rebuild_intent(second, fourth, Desired::Paused, pauses, resumes, None),
            Err(DomainError::InvalidIntentHistory)
        );
    }
}
