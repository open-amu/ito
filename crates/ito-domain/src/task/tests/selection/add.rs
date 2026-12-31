//! Adding a choice is one command even when no writer is requested.
//! Later changes consume their own versions and never rewrite that start.

use super::*;
use crate::{Creation, Revision, Start};

fn add(start: Start, initial: &Selection) -> Result<Task, DomainError> {
    let base = new_task();
    let owner = base.execution();
    Task::add(
        owner.task,
        owner.id,
        owner.session,
        base.download(),
        start,
        initial,
    )
}

#[test]
fn sharing_cannot_detach_a_pending_check_or_bypass_a_restart_barrier() {
    let task = add(Start::Run, &choice()).expect("initial");
    let owner = task.execution().task;
    let writer = binding(&task);
    let bound = task
        .dispatch(writer.attempt)
        .expect("sent")
        .bind(writer)
        .expect("bound")
        .0;
    let queued = task
        .request_recheck(owner, task.control_version())
        .expect("queued");
    let retiring = bound
        .request_recheck(owner, bound.control_version())
        .expect("retiring");
    let scanning = queued.dispatch(writer.attempt).expect("scan");
    for pending in [&queued, &retiring, &scanning] {
        assert_eq!(
            pending.configure_sharing(owner, pending.control_version()),
            Err(DomainError::NotReady)
        );
        assert_eq!(
            pending.configure_sharing(owner, task.control_version()),
            Err(DomainError::VersionConflict {
                expected: task.control_version(),
                actual: pending.control_version(),
            })
        );
        assert!(pending.recheck_requested());
    }
    let cancelled = scanning
        .pause(owner, scanning.control_version())
        .expect("cancel");
    let updated = cancelled
        .configure_sharing(owner, cancelled.control_version())
        .expect("policy");
    assert!(updated.needs_full_recheck());
    assert!(updated.rechecking());
    assert_eq!(updated.desired(), Desired::Paused);
    assert_eq!(updated.selection(), cancelled.selection());
}

#[test]
fn adding_a_task_records_one_command_with_pending_files_and_no_writer() {
    let first = choice();
    for (start, intent) in [(Start::Run, Desired::Run), (Start::Paused, Desired::Paused)] {
        let task = add(start, &first).expect("first choice");
        assert_eq!(task.execution(), new_task().execution());
        assert_eq!(task.download(), new_task().download());
        assert_eq!(task.desired(), intent);
        assert_eq!(task.revision(), Revision::INITIAL);
        assert_eq!(task.control_version(), ControlVersion::INITIAL);
        assert_eq!(task.selection(), Some(Pending(first.key())));
        assert!(!task.inherited_selection());
        assert_eq!(task.confirmed_selection(), None);
        assert_eq!(task.creation(), Creation::Ready);
        assert_eq!(task.last_attempt(), None);
        let writer = binding(&task);
        let dispatch = task.dispatch(writer.attempt);
        match start {
            Start::Run => {
                let sent = dispatch.expect("eligible");
                assert_eq!(sent.revision().get(), 2);
                assert_eq!(sent.selection(), task.selection());
            }
            Start::Paused => assert_eq!(dispatch, Err(DomainError::NotReady)),
        }
        let removed = super::super::remove(&task).expect("removed").0;
        assert_eq!(removed.control_version().get(), 2);
        assert_eq!(removed.revision().get(), 2);
        assert_eq!(removed.creation(), Creation::Superseded);
        assert_eq!(removed.selection(), task.selection());
        assert_eq!(removed.dispatch(writer.attempt), Err(DomainError::NotReady));
    }
}

#[test]
fn add_accepts_only_the_first_version_and_replacements_require_a_pause() {
    let first = choice();
    let second = Selection::rebuild(
        first.manifest(),
        SelectionVersion::new(2).expect("second"),
        first.files(),
    )
    .expect("same files");
    for start in [Start::Run, Start::Paused] {
        assert_eq!(add(start, &second), Err(DomainError::SelectionConflict));
        let task = add(start, &first).expect("add");
        let replacement = task.select(task.execution().task, task.control_version(), &second);
        match start {
            Start::Run => assert_eq!(replacement, Err(DomainError::NotReady)),
            Start::Paused => {
                let next = replacement.expect("replacement");
                assert_eq!(next.revision().get(), 2);
                assert_eq!(next.control_version().get(), 2);
                assert_eq!(next.selection(), Some(Pending(second.key())));
                assert_eq!(next.desired(), Desired::Paused);
            }
        }
    }
}

#[test]
fn rebuilding_replaces_only_the_pending_initial_choice_without_new_commands() {
    let first = choice();
    let mut pending = add(Start::Paused, &first).expect("admission");
    for selections in 1..=8 {
        let key = pending.selection().expect("requested").key();
        assert_eq!(key.selection_version.get(), selections);
        let rebuilt = new_task()
            .rebuild_intent(
                ControlVersion::INITIAL,
                pending.control_version(),
                Desired::Paused,
                0,
                0,
                Some(Start::Paused),
            )
            .expect("paused at admission")
            .rebuild_preselection(key, Some(Start::Paused));
        assert_eq!(rebuilt.as_ref(), Ok(&pending));
        let next = Selection::rebuild(
            first.manifest(),
            SelectionVersion::new(selections + 1).expect("next choice"),
            first.files(),
        )
        .expect("valid members");
        pending = pending
            .select(pending.execution().task, pending.control_version(), &next)
            .expect("paused replacement");
    }
    assert_eq!(
        new_task().rebuild_preselection(first.key(), None),
        Err(DomainError::InvalidSelection)
    );
}

#[test]
fn bound_initial_history_needs_its_own_origin_and_a_pause_must_precede_dispatch_with_resume() {
    let first = choice();
    let task = add(Start::Run, &first).expect("admission");
    let writer = binding(&task);
    let pending = task
        .dispatch(writer.attempt)
        .expect("run")
        .bind(writer)
        .expect("bound")
        .0;
    let history =
        SelectionHistory::rebuild(first.key(), Some(SelectionVersion::INITIAL), None, 0, 0)
            .expect("unconfirmed");
    assert_eq!(
        bound().rebuild_selection(history.clone(), 0, Some(Start::Run)),
        Ok(pending.clone())
    );
    assert_eq!(
        bound().rebuild_selection(history.clone(), 0, None),
        Err(DomainError::InvalidSelection)
    );
    assert_eq!(
        pending.rebuild_selection(history, 0, Some(Start::Run)),
        Err(DomainError::InvalidSelection)
    );
    assert_eq!(
        bound().rebuild_intent(
            ControlVersion::INITIAL,
            ControlVersion::INITIAL,
            Desired::Run,
            0,
            0,
            Some(Start::Paused)
        ),
        Err(DomainError::InvalidIntentHistory)
    );
    let second = ControlVersion::new(2).expect("resume");
    let sent = Task::rebuild_dispatch(
        task.download(),
        writer.attempt,
        Revision::new(3).expect("grant"),
    )
    .expect("dispatched after resume");
    assert_eq!(
        sent.rebuild_intent(second, second, Desired::Run, 0, 0, Some(Start::Paused))
            .expect("resume in grant")
            .desired(),
        Desired::Run
    );
}

#[test]
fn an_explicit_check_of_a_paused_add_is_interruptible_without_changing_the_files() {
    let original = add(Start::Paused, &choice()).expect("task");
    let task = original.execution().task;
    let checking = original
        .request_recheck(task, original.control_version())
        .expect("request");
    assert!(checking.recheck_requested());
    assert_eq!(checking.desired(), Desired::Paused);
    assert_eq!(checking.selection(), original.selection());
    assert_eq!(
        checking.request_recheck(task, checking.control_version()),
        Err(DomainError::UnchangedIntent)
    );
    let stopped = checking
        .pause(task, checking.control_version())
        .expect("cancel");
    assert!(!stopped.recheck_requested());
    let writer = binding(&checking);
    assert_eq!(stopped.dispatch(writer.attempt), Err(DomainError::NotReady));
    let sent = checking.dispatch(writer.attempt).expect("send");
    let bound = sent.bind(writer).expect("bind").0;
    assert!(bound.rechecking());
    assert_eq!(
        bound.binding_action(writer),
        Some(crate::ControlEffect::Pause)
    );
    let stopped = bound
        .pause(task, bound.control_version())
        .expect("stop scan");
    assert!(!stopped.recheck_requested());
    assert!(stopped.rechecking());
    assert_eq!(
        stopped.resume(task, stopped.control_version()),
        Err(DomainError::NotReady)
    );
}

#[test]
fn a_paused_check_can_retry_only_after_non_execution_and_while_still_requested() {
    use crate::{Attempt, CreateAttempt, NonExecution, NonExecutionProof};

    let original = add(Start::Paused, &choice()).expect("task");
    let id = original.execution().task;
    let checking = original
        .request_recheck(id, original.control_version())
        .expect("request");
    let first = binding(&checking);
    let next = CreateAttempt {
        number: Attempt::new(2).expect("second attempt"),
        ..first.attempt
    };
    let sent = checking.dispatch(first.attempt).expect("send");
    let lost = sent.mark_uncertain(first.attempt).expect("lost");
    assert_eq!(lost.dispatch(next), Err(DomainError::NotReady));
    let proof = NonExecution {
        attempt: first.attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let ready = lost.confirm_non_execution(proof).expect("no writer");
    assert_eq!(ready.creation(), Creation::Ready);
    assert!(ready.recheck_requested());
    assert_eq!(ready.last_attempt(), Some(first.attempt.number));
    let retry = ready.dispatch(next).expect("retry paused check");
    assert_eq!(
        ready.dispatch(first.attempt),
        Err(DomainError::UnexpectedAttempt)
    );
    assert_eq!(
        retry.confirm_non_execution(proof),
        Err(DomainError::UnexpectedAttempt)
    );
    assert_eq!(retry.desired(), Desired::Paused);
    assert_eq!(retry.control_version(), checking.control_version());
    assert_eq!(retry.revision().get(), ready.revision().get() + 1);
    assert_eq!(retry.selection(), checking.selection());
    assert!(retry.needs_full_recheck());
    let cancelled = ready.pause(id, ready.control_version()).expect("cancel");
    assert_eq!(cancelled.retry_restart(), Err(DomainError::NotReady));
    let fresh = cancelled
        .request_recheck(id, cancelled.control_version())
        .expect("new check");
    assert_eq!(
        fresh.control_version().get(),
        checking.control_version().get() + 2
    );
    assert_eq!(fresh.retry_restart(), Err(DomainError::NotReady));
    assert!(fresh.dispatch(next).is_ok());
    let removed = super::super::remove(&ready).expect("remove").0;
    let held = ready.freeze_after_restore().expect("restore");
    let conflict = ready
        .compare_create_outcome(first.attempt, crate::CreateOutcome::Bound(first.id))
        .expect("same attempt")
        .expect("contradiction")
        .0;
    for blocked in [cancelled, removed, held, conflict] {
        assert_eq!(blocked.dispatch(next), Err(DomainError::NotReady));
    }
}
