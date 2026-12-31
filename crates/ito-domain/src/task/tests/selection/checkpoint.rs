//! Only a verified writer can hand off. No earlier grant, pause,
//! priority observation or verified byte is valid in a fresh session.

mod completion;
mod coverage;
mod exit;
mod running;

use super::{binding, bound, choice};
use crate::{
    Binding, CheckpointSerial, Completion, ControlEffect, ControlVersion, CreateAttempt, Desired,
    DomainError, ExecutionId, Generation, InstanceEpoch, NonExecution, NonExecutionProof,
    RetirementCompletion, SelectionHistory, Task, TaskId,
};

fn progress(completion: Completion) -> crate::SelectionProgress {
    let (bytes, wanted) = match completion {
        Completion::AllVerified => (1, 1),
        Completion::WantedOnly => (4, 4),
        Completion::Incomplete => (0, 4),
    };
    crate::SelectionProgress::new(completion, bytes, wanted).expect("consistent seal")
}

fn serial(value: u64) -> CheckpointSerial {
    CheckpointSerial::new(value).expect("serial")
}

fn confirmed(task: &Task, writer: Binding) -> Task {
    let selection = choice();
    let proof = selection
        .confirm(selection.manifest(), selection.selection_version(), &[true])
        .expect("readback");
    task.confirm_selection(writer, &proof)
        .expect("match")
        .expect("advance")
}

fn paused() -> Task {
    let task = bound();
    let writer = binding(&task);
    let task_id = task.execution().task;
    let selected = task
        .select(task_id, task.control_version(), &choice())
        .expect("select");
    let active = confirmed(&selected, writer);
    let paused = active
        .pause(task_id, active.control_version())
        .expect("pause");
    assert_eq!(
        paused.checkpoint(
            writer,
            choice().key(),
            serial(1),
            progress(Completion::AllVerified)
        ),
        Err(DomainError::NotReady)
    );
    paused.observed_pause(writer, true).expect("quiescent")
}

fn replacement(task: &Task) -> CreateAttempt {
    let mut attempt = binding(task).attempt;
    attempt.execution.generation = Generation::new(2).expect("generation");
    attempt.execution.id = ExecutionId::new(99).expect("execution");
    attempt.execution.session.epoch = InstanceEpoch::new(5).expect("epoch");
    attempt
}

fn saved() -> Task {
    let paused = paused();
    paused
        .checkpoint(
            binding(&paused),
            choice().key(),
            serial(1),
            progress(Completion::AllVerified),
        )
        .expect("seal")
}

fn restarted() -> Task {
    let task = saved();
    task.restart(
        binding(&task),
        choice().key(),
        replacement(&task),
        serial(1),
    )
    .expect("grant")
}

#[test]
fn a_serial_is_contiguous_and_a_handoff_requires_exactly_the_next_generation_and_a_new_session() {
    let task = saved();
    let writer = binding(&task);
    let key = choice().key();
    for value in [1, 3] {
        assert_eq!(
            task.checkpoint(
                writer,
                key,
                serial(value),
                progress(Completion::AllVerified)
            ),
            Err(DomainError::StaleSample)
        );
    }
    let second = task
        .checkpoint(writer, key, serial(2), progress(Completion::AllVerified))
        .expect("next");
    assert_eq!(second.revision().get(), task.revision().get() + 1);
    assert_eq!(second.control_version(), task.control_version());
    let attempt = replacement(&task);
    let mut wrong = [attempt; 4];
    wrong[0].execution.id = task.execution().id;
    wrong[1].execution.session = task.execution().session;
    wrong[2].execution.generation = Generation::new(3).expect("skip");
    wrong[3].execution.task = TaskId::new(99).expect("other");
    for invalid in wrong {
        assert_eq!(
            task.restart(writer, key, invalid, serial(1)),
            Err(DomainError::StaleExecution)
        );
    }
    assert!(paused().restart(writer, key, attempt, serial(1)).is_err());
    assert!(
        task.freeze_after_restore()
            .expect("held")
            .restart(writer, key, attempt, serial(1))
            .is_err()
    );
}

#[test]
fn the_new_writer_must_pause_confirm_and_rehash_before_any_resume_or_reselection() {
    let task = restarted();
    let writer = binding(&task);
    let task_id = task.execution().task;
    let control_version = task.control_version();
    assert_eq!(task.checkpoint_serial(), None);
    assert!(task.rechecking());
    assert_eq!(task.desired(), Desired::Paused);
    assert!(matches!(
        task.resume(task_id, ControlVersion::INITIAL),
        Err(DomainError::VersionConflict { .. })
    ));
    let bound = task.bind(writer).expect("writer").0;
    assert_eq!(bound.binding_action(writer), Some(ControlEffect::Pause));
    let paused = bound.observed_pause(writer, true).expect("paused");
    assert_eq!(
        paused.binding_action(writer),
        Some(ControlEffect::Select(choice().key()))
    );
    let confirmed = confirmed(&paused, writer);
    for stage in [&task, &bound, &paused, &confirmed] {
        assert_eq!(stage.progress(), Some(progress(Completion::AllVerified)));
        assert_eq!(
            stage.resume(task_id, control_version),
            Err(DomainError::NotReady)
        );
        assert_eq!(
            stage.select(task_id, control_version, &choice()),
            Err(DomainError::NotReady)
        );
        assert!(
            !stage
                .remove(task_id, control_version)
                .expect("remove")
                .0
                .rechecking()
        );
    }
    let verified = confirmed
        .checkpoint(
            writer,
            choice().key(),
            serial(1),
            progress(Completion::AllVerified),
        )
        .expect("new checkpoint");
    assert!(!verified.rechecking());
    assert_eq!(
        verified
            .resume(task_id, control_version)
            .expect("resume")
            .binding_action(writer),
        Some(ControlEffect::Resume)
    );
    let refused = paused
        .reject_selection(writer, choice().key())
        .expect("rejection")
        .expect("changed");
    assert!(!refused.rechecking());
    assert_eq!(refused.recorded_progress(), None);
    assert!(refused.resume(task_id, control_version).is_ok());
}

#[test]
fn only_proven_absence_permits_another_pinned_attempt_in_the_same_session() {
    let task = restarted();
    let attempt = binding(&task).attempt;
    let uncertain = task.mark_uncertain(attempt).expect("unknown");
    assert!(task.retry_restart().is_err());
    assert!(uncertain.retry_restart().is_err());
    let ready = uncertain
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("no writer");
    let (retry, next) = ready.retry_restart().expect("retry");
    assert_eq!(retry.execution(), attempt.execution);
    assert_eq!(next.number.get(), 2);
    assert_eq!(ready.dispatch(next), Err(DomainError::NotReady));
    assert!(
        ready
            .freeze_after_restore()
            .expect("hold")
            .retry_restart()
            .is_err()
    );
    assert!(
        ready
            .remove(ready.execution().task, ready.control_version())
            .expect("remove")
            .0
            .retry_restart()
            .is_err()
    );
    assert!(retry.retry_restart().is_err());
}

#[test]
fn rebuilding_an_ordinary_choice_cannot_overwrite_an_existing_pending_head() {
    let task = bound();
    let pending = task
        .select(task.execution().task, task.control_version(), &choice())
        .expect("pending");
    let key = choice().key();
    let history =
        SelectionHistory::rebuild(key, None, Some(key.selection_version), 1, 0).expect("history");
    assert_eq!(
        pending.rebuild_selection(history, 0, None),
        Err(DomainError::InvalidSelection)
    );
}

#[test]
fn retiring_a_writer_preserves_intent_but_never_grants_a_create_or_confirms_a_choice() {
    let old = bound();
    let pending = old
        .select(old.execution().task, old.control_version(), &choice())
        .expect("queued");
    let active = confirmed(&pending, binding(&old));
    for task in [old, pending, active, saved()] {
        let next = replacement(&task);
        let fresh = task
            .retire(next.execution, RetirementCompletion::Preserve)
            .expect("unsent");
        assert_eq!(fresh.revision().get(), task.revision().get() + 1);
        assert_eq!(fresh.control_version(), task.control_version());
        assert_eq!(fresh.desired(), task.desired());
        assert_eq!(fresh.execution(), next.execution);
        assert_eq!(fresh.creation(), crate::Creation::Ready);
        assert_eq!(fresh.checkpoint_serial(), None);
        assert_eq!(fresh.writers().bindings().count(), 0);
        assert_eq!(fresh.confirmed_selection(), None);
        assert_eq!(fresh.rechecking(), task.selection().is_some());
        assert_eq!(fresh.latest_selection(), task.latest_selection());
        assert_eq!(
            task.retire(task.execution(), RetirementCompletion::Preserve),
            Err(DomainError::StaleExecution)
        );
        let running = if task.desired() == Desired::Paused {
            fresh
                .resume(next.execution.task, fresh.control_version())
                .expect("resume in queue")
        } else {
            fresh
        };
        let granted = running.dispatch(next).expect("separate grant");
        assert_eq!(granted.rechecking(), task.selection().is_some());
        assert_eq!(
            granted.retire(
                replacement(&granted).execution,
                RetirementCompletion::Preserve
            ),
            Err(DomainError::NotReady)
        );
    }
}

#[test]
fn an_unsent_successor_can_replace_its_default_and_a_paused_choice_without_losing_the_recheck() {
    let paused = saved();
    let attempt = replacement(&paused);
    let task_id = attempt.execution.task;
    let ready = paused
        .retire(attempt.execution, RetirementCompletion::Preserve)
        .expect("retire");
    let choose = |task: &Task| task.select(task_id, task.control_version(), &choice());
    let running = ready.resume(task_id, ready.control_version()).expect("run");
    let sent = running.dispatch(attempt).expect("grant");
    let held = ready.freeze_after_restore().expect("restore");
    let queued = choose(&ready).expect("first choice");
    for task in [&ready, &running] {
        assert!(task.can_select_before_dispatch());
        let next = choose(task).expect("replace default");
        assert_eq!(next.desired(), task.desired());
        assert_eq!(
            next.control_version().get(),
            task.control_version().get() + 1
        );
        assert_eq!(next.revision().get(), task.revision().get() + 1);
        assert_eq!(next.last_attempt(), None);
        assert_eq!(next.confirmed_selection(), None);
        assert!(next.rechecking());
    }
    let uncertain = sent.mark_uncertain(attempt).expect("unknown");
    let bound = sent.bind(binding(&sent)).expect("writer").0;
    let resumed = queued
        .resume(task_id, queued.control_version())
        .expect("request run");
    let frozen = queued.freeze_after_restore().expect("restore");
    for task in [&resumed, &frozen, &held, &sent, &uncertain, &bound] {
        assert!(!task.can_select_before_dispatch());
        assert_eq!(choose(task), Err(DomainError::NotReady));
    }
    let retry = choice().for_recheck(choice().key()).expect("later version");
    let replaced = queued
        .select(task_id, queued.control_version(), &retry)
        .expect("paused and unsent");
    assert_eq!(
        replaced.selection(),
        Some(crate::SelectionStatus::Pending(retry.key()))
    );
    assert_eq!(replaced.confirmed_selection(), None);
    assert_eq!(
        replaced.control_version().get(),
        queued.control_version().get() + 1
    );
    assert_eq!(replaced.revision().get(), queued.revision().get() + 1);
    assert!(replaced.rechecking());
    assert_eq!(replaced.desired(), Desired::Paused);
    assert_eq!(replaced.last_attempt(), None);
    assert_eq!(choose(&replaced), Err(DomainError::SelectionConflict));
    assert_eq!(
        ready.select(task_id, ready.control_version(), &retry),
        Err(DomainError::SelectionConflict)
    );
    let removed = ready
        .remove(task_id, ready.control_version())
        .expect("removed")
        .0;
    assert!(!removed.can_select_before_dispatch());
    assert_eq!(choose(&removed), Err(DomainError::AlreadyRemoved));
}

#[test]
fn returning_files_can_only_supply_the_first_dispatch_of_an_empty_retirement() {
    let original = bound();
    let id = original.execution().task;
    let old = original
        .select(id, original.control_version(), &choice())
        .expect("selected");
    let refused = old
        .reject_selection(binding(&original), choice().key())
        .expect("correlated")
        .expect("refused");
    let next = replacement(&refused);
    let ready = refused
        .retire(next.execution, RetirementCompletion::Discard)
        .expect("retire");
    let manifest = choice().manifest_id();
    let sent = ready.dispatch_returned(next, manifest).expect("returned");
    assert_eq!(sent.control_version(), refused.control_version());
    assert_eq!(sent.revision().get(), ready.revision().get() + 1);
    assert_eq!(
        sent.selection(),
        Some(crate::SelectionStatus::Pending(choice().key()))
    );
    assert!(sent.needs_full_recheck() && sent.rechecking());
    assert_eq!(sent.progress(), None);
    assert_eq!(sent.confirmed_selection(), None);
    let edit = ready
        .select(id, ready.control_version(), &choice())
        .expect("superseding choice");
    let paused = ready.pause(id, ready.control_version()).expect("pause");
    let removed = ready.remove(id, ready.control_version()).expect("remove").0;
    let held = ready.freeze_after_restore().expect("freeze");
    let inherited = old
        .retire(next.execution, RetirementCompletion::Discard)
        .expect("ordinary default");
    let lost = sent.mark_uncertain(next).expect("uncertain");
    let live = sent.bind(binding(&sent)).expect("writer").0;
    for task in [
        &original, &old, &refused, &edit, &paused, &removed, &held, &inherited, &sent, &lost, &live,
    ] {
        assert_eq!(
            task.dispatch_returned(
                CreateAttempt {
                    execution: task.execution(),
                    ..next
                },
                manifest
            ),
            Err(DomainError::NotReady)
        );
    }
    assert_eq!(
        ready.dispatch_returned(binding(&original).attempt, manifest),
        Err(DomainError::StaleExecution)
    );
    assert_eq!(ready.selection(), None);
    assert_eq!(ready.last_attempt(), None);
}
