//! Restart fences writer activity without inventing a pause command. Only
//! a verified replacement may resume, and only if Run is still current.

use super::*;

fn running() -> Task {
    let task = bound();
    let selected = task
        .select(task.execution().task, task.control_version(), &choice())
        .expect("select");
    confirmed(&selected, binding(&task))
}

fn grant() -> Task {
    let live = running();
    let writer = binding(&live);
    let key = choice().key();
    let saved = live
        .checkpoint(writer, key, serial(1), progress(Completion::AllVerified))
        .expect("live capture");
    assert_eq!(saved.control_version(), live.control_version());
    assert_eq!(saved.revision().get(), live.revision().get() + 1);
    assert_eq!(saved.writers(), live.writers());
    assert_eq!(saved.binding_action(writer), None);
    assert_eq!(
        saved.check_capture(writer, key, true),
        Err(DomainError::NotReady)
    );
    let next = saved
        .restart(writer, key, replacement(&saved), serial(1))
        .expect("handoff");
    assert_eq!(next.desired(), Desired::Run);
    assert_eq!(next.control_version(), live.control_version());
    assert!(next.rechecking());
    next
}

fn settle(task: &Task) -> Task {
    let writer = binding(task);
    let live = task.bind(writer).expect("binding").0;
    assert_eq!(live.binding_action(writer), Some(ControlEffect::Pause));
    let selection = choice();
    let proof = selection
        .confirm(selection.manifest(), selection.selection_version(), &[true])
        .expect("readback");
    assert_eq!(
        live.confirm_selection(writer, &proof),
        Err(DomainError::NotReady)
    );
    let paused = live.observed_pause(writer, true).expect("physical pause");
    assert_eq!(
        paused.binding_action(writer),
        Some(ControlEffect::Select(selection.key()))
    );
    let settled = confirmed(&paused, writer);
    assert_eq!(settled.binding_action(writer), None);
    assert!(settled.rechecking());
    settled
}

#[test]
fn a_live_handoff_keeps_run_but_never_resumes_before_recheck() {
    let task = grant();
    let writer = binding(&task);
    let settled = settle(&task);
    let key = choice().key();
    assert_eq!(settled.check_capture(writer, key, true), Ok(()));
    let running_again = settled
        .observed_pause(writer, false)
        .expect("unexpected activity");
    assert_eq!(
        running_again.binding_action(writer),
        Some(ControlEffect::Pause)
    );
    assert_eq!(
        running_again.checkpoint(writer, key, serial(1), progress(Completion::AllVerified)),
        Err(DomainError::NotReady)
    );
    let verified = settled
        .checkpoint(writer, key, serial(1), progress(Completion::AllVerified))
        .expect("rechecked");
    assert_eq!(verified.control_version(), task.control_version());
    assert_eq!(verified.writers().binding_paused(writer), Some(true));
    assert_eq!(verified.binding_action(writer), Some(ControlEffect::Resume));
    assert_eq!(
        verified
            .observed_pause(writer, false)
            .expect("resumed")
            .binding_action(writer),
        None
    );
}

#[test]
fn pause_during_recheck_is_not_lost_and_removal_supersedes_the_barrier() {
    let task = grant();
    let id = task.execution().task;
    let writer = binding(&task);
    let paused = task.pause(id, task.control_version()).expect("user pause");
    let settled = settle(&paused);
    let removed = settled
        .remove(id, settled.control_version())
        .expect("remove")
        .0;
    assert_eq!(removed.binding_action(writer), Some(ControlEffect::Stop));
    assert_eq!(
        removed.checkpoint(
            writer,
            choice().key(),
            serial(1),
            progress(Completion::AllVerified)
        ),
        Err(DomainError::NotReady)
    );
    let verified = settled
        .checkpoint(
            writer,
            choice().key(),
            serial(1),
            progress(Completion::AllVerified),
        )
        .expect("rechecked");
    assert_eq!(verified.desired(), Desired::Paused);
    assert_eq!(verified.binding_action(writer), None);
    assert_eq!(verified.control_version(), paused.control_version());
}

#[test]
fn inherited_rejection_allows_a_fresh_choice_without_resuming_an_empty_picker() {
    let task = grant();
    let writer = binding(&task);
    let paused = task
        .bind(writer)
        .expect("bound")
        .0
        .observed_pause(writer, true)
        .expect("pause");
    let key = choice().key();
    let rejected = paused
        .reject_selection(writer, key)
        .expect("matched")
        .expect("refusal");
    assert!(!rejected.rechecking());
    assert_eq!(rejected.binding_action(writer), None);
    let replacement = choice().for_recheck(key).expect("new version");
    let pending = rejected
        .select(
            task.execution().task,
            rejected.control_version(),
            &replacement,
        )
        .expect("new choice");
    assert_eq!(
        pending.binding_action(writer),
        Some(ControlEffect::Select(replacement.key()))
    );
    let proof = replacement
        .confirm(
            replacement.manifest(),
            replacement.selection_version(),
            &[true],
        )
        .expect("readback");
    let confirmed = pending
        .confirm_selection(writer, &proof)
        .expect("matching")
        .expect("first confirmation");
    assert!(confirmed.rechecking());
    assert_eq!(confirmed.binding_action(writer), None);
    let sealed = confirmed
        .checkpoint(
            writer,
            replacement.key(),
            serial(1),
            progress(Completion::AllVerified),
        )
        .expect("verified replacement");
    assert!(!sealed.rechecking());
    assert_eq!(sealed.binding_action(writer), Some(ControlEffect::Resume));
}

#[test]
fn a_proven_absent_running_restart_cannot_be_retried_through_ordinary_dispatch() {
    let task = grant();
    let attempt = binding(&task).attempt;
    let ready = task
        .mark_uncertain(attempt)
        .expect("uncertain")
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("absent");
    let (retry, next) = ready.retry_restart().expect("pinned retry");
    assert_eq!(ready.dispatch(next), Err(DomainError::NotReady));
    assert_eq!(retry.desired(), Desired::Run);
    assert!(retry.rechecking());
    assert_eq!(next.number.get(), 2);
}

#[test]
fn a_second_crash_requires_the_original_source_and_a_fresh_execution() {
    let task = grant();
    let writer = binding(&running());
    let key = choice().key();
    let mut next = replacement(&task);
    next.execution.id = ExecutionId::new(100).expect("third");
    next.execution.generation = Generation::new(3).expect("third");
    next.execution.session.epoch = InstanceEpoch::new(6).expect("third");
    assert_eq!(
        task.restart(writer, key, next, serial(1)),
        Err(DomainError::NotReady)
    );
    let settled = settle(&task);
    let mut other = writer;
    other.attempt.execution.id = ExecutionId::new(55).expect("other");
    assert_eq!(
        settled.restart(other, key, next, serial(1)),
        Err(DomainError::StaleExecution)
    );
    let third = settled
        .restart(writer, key, next, serial(1))
        .expect("new handoff");
    assert_eq!(third.checkpoint_serial(), None);
    assert_eq!(third.control_version(), settled.control_version());
    assert_eq!(third.revision().get(), settled.revision().get() + 1);
    assert!(settle(&third).rechecking());
    next.execution.id = writer.attempt.execution.id;
    assert_eq!(
        settled.restart(writer, key, next, serial(1)),
        Err(DomainError::StaleExecution)
    );
}

#[test]
fn interrupted_inheritance_needs_a_new_session_but_no_fabricated_pause_or_selection() {
    let second = grant();
    let binding_two = binding(&second);
    let source = binding(&running());
    let key = choice().key();
    let mut next = replacement(&second);
    next.execution.id = ExecutionId::new(100).expect("third");
    next.execution.generation = Generation::new(3).expect("third");
    next.execution.session.epoch = InstanceEpoch::new(6).expect("third");
    let uncertain = second
        .mark_uncertain(binding_two.attempt)
        .expect("uncertain");
    let absent = uncertain
        .confirm_non_execution(NonExecution {
            attempt: binding_two.attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("confirmed absent");
    let live = second.bind(binding_two).expect("bound").0;
    let paused = live.observed_pause(binding_two, true).expect("paused");
    let frozen = live.freeze_after_restore().expect("frozen");
    let removed = live
        .remove(live.execution().task, live.control_version())
        .expect("remove")
        .0;
    let declined = paused
        .reject_selection(binding_two, key)
        .expect("outcome")
        .expect("declined");
    for blocked in [second, uncertain, frozen, removed, declined] {
        assert!(blocked.restart(source, key, next, serial(1)).is_err());
    }
    for old in [absent, live, paused] {
        let fresh = old
            .restart(source, key, next, serial(1))
            .expect("inherit again");
        let mut stale = next;
        stale.execution.session = old.execution().session;
        assert_eq!(
            old.restart(source, key, stale, serial(1)),
            Err(DomainError::StaleExecution)
        );
        assert_eq!(fresh.execution(), next.execution);
        assert_eq!(fresh.revision().get(), old.revision().get() + 1);
        assert_eq!(fresh.control_version(), old.control_version());
        assert_eq!(fresh.desired(), old.desired());
        assert!(fresh.confirmed_selection().is_none());
        assert_eq!(fresh.checkpoint_serial(), None);
        assert_eq!(fresh.writers().bindings().count(), 0);
        assert!(settle(&fresh).rechecking());
    }
}

#[test]
fn only_a_sealed_sample_can_outlive_an_unacknowledged_user_pause() {
    let live = running();
    let key = choice().key();
    let writer = binding(&live);
    let pause = |task: &Task| {
        task.pause(task.execution().task, task.control_version())
            .expect("pause")
    };
    let pending = pause(&live);
    assert!(
        pending
            .restart(writer, key, replacement(&pending), serial(1))
            .is_err()
    );
    let saved = live
        .checkpoint(writer, key, serial(1), progress(Completion::AllVerified))
        .expect("running sample");
    let pending = pause(&saved);
    assert_eq!(
        pending.checkpoint(writer, key, serial(2), progress(Completion::AllVerified)),
        Err(DomainError::NotReady)
    );
    let grant = pending
        .restart(writer, key, replacement(&pending), serial(1))
        .expect("retire prior session");
    assert_eq!(grant.desired(), Desired::Paused);
    assert_eq!(grant.control_version(), pending.control_version());
    assert!(grant.rechecking());
    let removed = pending
        .remove(pending.execution().task, pending.control_version())
        .expect("remove")
        .0;
    assert!(
        removed
            .restart(writer, key, replacement(&pending), serial(1))
            .is_err()
    );
}
