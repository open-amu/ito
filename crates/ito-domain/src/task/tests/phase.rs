//! Release closes ownership permanently. Late evidence still carries stop
//! duties, while a restore survey may only lift the inherited hold.

use super::{binding, new_task, remove};
use crate::{
    Attempt, Binding, ControlEffect, CreateAttempt, CreateOutcome, Creation, Desired, DomainError,
    NonExecution, NonExecutionProof, Task,
};
use DomainError::{AlreadyRemoved, NotReady, UnexpectedAttempt};

fn retired() -> (Task, Binding) {
    let task = new_task();
    let writer = binding(&task);
    let retired = task
        .dispatch(writer.attempt)
        .expect("dispatch")
        .mark_uncertain(writer.attempt)
        .expect("lost reply")
        .confirm_non_execution(NonExecution {
            attempt: writer.attempt,
            proof: NonExecutionProof::IdempotencyRecord,
        })
        .expect("authoritative absence");
    (retired, writer)
}

#[test]
fn supersession_preserves_the_proof_but_a_new_dispatch_replaces_it() {
    let (ready, writer) = retired();
    let attempt = writer.attempt;
    let superseded = remove(&ready).expect("remove").0;
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(superseded.creation(), Creation::Superseded);
    for task in [&ready, &superseded] {
        assert_eq!(task.last_attempt(), Some(attempt.number));
        let (conflict, action) = task
            .compare_create_outcome(attempt, CreateOutcome::Bound(writer.id))
            .expect("valid lifetime")
            .expect("proof contradicted");
        assert_eq!(
            conflict.creation(),
            Creation::Quarantined {
                attempt: attempt.number,
                recorded: CreateOutcome::NotApplied(NonExecutionProof::IdempotencyRecord),
                observed: CreateOutcome::Bound(writer.id),
            }
        );
        assert_eq!(
            action.stop_targets().contains(&writer.id),
            task.desired() == Desired::Removed
        );
    }
    assert_eq!(ready.dispatch(attempt), Err(UnexpectedAttempt));
    let retry = CreateAttempt {
        number: Attempt::new(5).expect("new dispatch"),
        ..attempt
    };
    let sent = ready.dispatch(retry).expect("eligible");
    assert_eq!(sent.last_attempt(), Some(retry.number));
    assert_eq!(
        sent.compare_create_outcome(attempt, CreateOutcome::Bound(writer.id)),
        Err(UnexpectedAttempt)
    );
    assert!(sent.writers().is_empty());
}

#[test]
fn a_late_writer_keeps_the_tombstone_and_rebuilds_the_original_release_once() {
    let (ready, writer) = retired();
    let removed = remove(&ready).expect("remove").0;
    let released = removed.release().expect("drain confirmed elsewhere");
    assert!(!released.is_frozen());
    let late = |task: &Task| {
        task.compare_create_outcome(writer.attempt, CreateOutcome::Bound(writer.id))
            .expect("verified")
            .expect("inconsistent")
    };
    let (conflict, action) = late(&released);
    assert!(conflict.is_released());
    assert!(conflict.is_frozen());
    assert_eq!(conflict.desired(), Desired::Removed);
    assert_eq!(conflict.binding_action(writer), Some(ControlEffect::Stop));
    assert_eq!(action.stop_targets(), &[writer.id]);
    assert_eq!(conflict.release(), Err(NotReady));
    assert_eq!(conflict.freeze_after_restore(), Err(NotReady));
    assert_eq!(
        conflict.resume(writer.attempt.execution.task, conflict.control_version()),
        Err(AlreadyRemoved)
    );
    assert_eq!(
        conflict.clone().rebuild_progress(0, 0, &[], true),
        Err(NotReady)
    );

    let (replayed, _) = late(&removed);
    assert_eq!(replayed.release(), Err(NotReady));
    assert_eq!(replayed.rebuild_progress(0, 0, &[], true), Ok(conflict));
}

#[test]
fn an_older_writer_can_still_be_stopped_after_a_later_attempt_was_released() {
    let (ready, writer) = retired();
    let attempt = CreateAttempt {
        number: Attempt::new(4).expect("successor"),
        ..writer.attempt
    };
    let later = ready
        .dispatch(attempt)
        .expect("delivery")
        .mark_uncertain(attempt)
        .expect("lost")
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("negative");
    let removed = remove(&later).expect("remove").0;
    let released = removed.release().expect("release");
    let conflict = released
        .historical_writer(writer)
        .expect("earlier attempt")
        .expect("new writer");
    assert_eq!(conflict.creation(), Creation::Superseded);
    assert!(conflict.is_released() && conflict.is_frozen());
    assert_eq!(conflict.binding_action(writer), Some(ControlEffect::Stop));
    let rebuilt = removed
        .historical_writer(writer)
        .expect("earlier attempt")
        .expect("new writer");
    assert_eq!(rebuilt.rebuild_progress(0, 0, &[], true), Ok(conflict));
}

#[test]
fn neither_rebuild_nor_normal_release_can_skip_removal_or_restore_verification() {
    let task = new_task();
    let paused = task
        .pause(task.execution().task, task.control_version())
        .expect("pause");
    let held = task.freeze_after_restore().expect("inherited");
    let removed = remove(&held).expect("remove while frozen").0;
    let pending = remove(&task.dispatch(binding(&task).attempt).expect("sent"))
        .expect("remove")
        .0;
    for invalid in [task, paused, held, removed.clone(), pending] {
        assert_eq!(invalid.release(), Err(NotReady));
        assert_eq!(invalid.rebuild_progress(0, 0, &[], true), Err(NotReady));
    }
    assert_eq!(removed.freeze_after_restore(), Ok(removed.clone()));
    let verified = removed.verify_restore(&[]).expect("complete survey");
    let released = verified.release().expect("removal preserved");
    assert!(released.is_released());
    assert_eq!(released.desired(), Desired::Removed);
}

#[test]
fn an_exit_only_releases_the_exact_removed_unanswered_create_and_never_settles_its_result() {
    let task = new_task();
    let writer = binding(&task);
    let attempt = writer.attempt;
    let sent = task.dispatch(attempt).expect("send");
    let lost = sent.mark_uncertain(attempt).expect("lost");
    let removed = remove(&lost).expect("remove").0;
    let held = removed.freeze_after_restore().expect("restore");
    let bound = removed.bind(writer).expect("reply").0;
    let absence = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absent = removed.confirm_non_execution(absence).expect("absence");
    let conflict = absent
        .compare_create_outcome(attempt, CreateOutcome::Bound(writer.id))
        .expect("contradiction")
        .expect("writer")
        .0;
    let rejected = removed
        .reject_create(crate::CreateRejection {
            attempt,
            reason: crate::RejectionCode::new(1).expect("reason"),
        })
        .expect("rejection");
    for blocked in [
        task,
        remove(&sent).expect("removed").0,
        lost,
        held,
        bound,
        absent,
        conflict,
        rejected,
    ] {
        assert_eq!(blocked.release_after_exit(attempt), Err(NotReady));
    }
    let wrong = CreateAttempt {
        number: Attempt::new(2).expect("other"),
        ..attempt
    };
    assert_eq!(removed.release_after_exit(wrong), Err(NotReady));
    assert_eq!(removed.release(), Err(NotReady));
    assert_eq!(
        removed.clone().rebuild_progress(0, 0, &[], true),
        Err(NotReady)
    );
    let closed = removed.release_after_exit(attempt).expect("exclusive exit");
    assert!(closed.is_released() && closed.writers().is_empty());
    assert_eq!(closed.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(closed.revision().get(), removed.revision().get() + 1);
    assert_eq!(closed.control_version(), removed.control_version());
    assert_eq!(closed.bind(writer), Err(UnexpectedAttempt));
    assert_eq!(
        closed.confirm_non_execution(absence),
        Err(UnexpectedAttempt)
    );
    assert_eq!(closed.release_after_exit(attempt), Err(NotReady));
}
