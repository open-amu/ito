//! A departed writer cannot acknowledge a new file set. Only its prior
//! confirmed selection may supply candidates to a new execution.

use super::*;
use crate::{
    Attempt, BindingId, FileId, FileManifest, InstanceId, LayoutEntry, ManifestId, Selection,
    SelectionStatus::{Confirmed, Pending},
};

fn choices() -> (Selection, Selection) {
    let id = ManifestId::new(9).expect("manifest");
    let [first, second] = [11, 12].map(|id| FileId::new(id).expect("file"));
    let files = [first, second].map(|file_id| LayoutEntry::Payload { file_id, bytes: 4 });
    let layout = FileManifest::new(id, 4, &files).expect("two payloads");
    let initial = Selection::new(&layout, id, &[first]).expect("first");
    let changed = initial
        .replace(id, initial.selection_version(), &[second])
        .expect("second");
    (initial, changed)
}

fn submit(task: &Task, choice: &Selection) -> Task {
    task.select(task.execution().task, task.control_version(), choice)
        .expect("select")
}

fn confirm(task: &Task, choice: &Selection) -> Task {
    let manifest = choice.manifest();
    let enabled = choice.priorities(manifest).expect("requested files");
    let proof = choice
        .confirm(manifest, choice.selection_version(), &enabled)
        .expect("readback");
    task.confirm_selection(binding(task), &proof)
        .expect("same writer")
        .expect("confirmed")
}

fn pending() -> (Task, Selection, Selection) {
    let (old, change) = choices();
    let active = confirm(&submit(&bound(), &old), &old);
    let sealed = active
        .checkpoint(
            binding(&active),
            old.key(),
            serial(1),
            progress(Completion::WantedOnly),
        )
        .expect("seal");
    (submit(&sealed, &change), old, change)
}

#[test]
fn an_unanswered_change_inherits_only_the_previous_choice_and_requires_a_new_readback() {
    let (run, previous, change) = pending();
    let paused = run
        .pause(run.execution().task, run.control_version())
        .expect("pause");
    for task in [run, paused] {
        let writer = binding(&task);
        let attempt = replacement(&task);
        assert_eq!(task.selection(), Some(Pending(change.key())));
        assert_eq!(task.confirmed_selection(), Some(previous.key()));
        assert_eq!(task.checkpoint_serial(), Some(serial(1)));
        assert_eq!(
            task.restart(writer, previous.key(), attempt, serial(1)),
            Err(DomainError::NotReady)
        );
        assert_eq!(
            task.check_capture(writer, previous.key(), false),
            Err(DomainError::NotReady)
        );
        assert_eq!(
            task.restart_after_exit(writer, change.key(), attempt),
            Err(DomainError::NotReady)
        );
        let next = task
            .restart_after_exit(writer, previous.key(), attempt)
            .expect("inherit");
        assert_eq!(next.recorded_progress(), None);
        assert_eq!(next.execution(), attempt.execution);
        assert_eq!(next.revision().get(), task.revision().get() + 1);
        assert_eq!(next.control_version(), task.control_version());
        assert_eq!(next.desired(), task.desired());
        assert!(next.rechecking());
        assert_eq!(next.writers().bindings().count(), 0);
        assert_eq!(next.checkpoint_serial(), None);
        assert_eq!(next.confirmed_selection(), None);
        assert_eq!(next.selection(), Some(Pending(previous.key())));
        let fresh = binding(&next);
        let bound = next.bind(fresh).expect("new writer").0;
        assert_eq!(bound.binding_action(fresh), Some(ControlEffect::Pause));
    }
}

#[test]
fn exit_cannot_replace_a_missing_seal_or_overrule_a_settled_choice_removal_or_restore() {
    let (pending, old, change) = pending();
    let writer = binding(&pending);
    let first = submit(&bound(), &old);
    let unsealed = submit(&confirm(&first, &old), &change);
    let removed = pending
        .remove(pending.execution().task, pending.control_version())
        .expect("remove")
        .0;
    let frozen = pending.freeze_after_restore().expect("restore");
    let confirmed = confirm(&pending, &change);
    assert_eq!(confirmed.selection(), Some(Confirmed(change.key())));
    let settled = pending
        .reject_selection(writer, change.key())
        .expect("reply")
        .expect("rejected");
    assert_eq!(settled.selection(), Some(Confirmed(old.key())));
    let attempt = replacement(&pending);
    for blocked in [
        bound(),
        first,
        unsealed,
        removed,
        frozen,
        confirmed,
        settled,
    ] {
        for key in [old.key(), change.key()] {
            assert_eq!(
                blocked.restart_after_exit(writer, key, attempt),
                Err(DomainError::NotReady)
            );
        }
    }
}

#[test]
fn exit_rejects_a_foreign_seal_or_binding_and_only_allows_a_fresh_successor() {
    let (task, previous, _) = pending();
    let writer = binding(&task);
    let key = previous.key();
    let attempt = replacement(&task);
    let mut other = key;
    other.manifest_id = ManifestId::new(10).expect("other layout");
    assert_eq!(
        task.restart_after_exit(writer, other, attempt),
        Err(DomainError::NotReady)
    );
    let mut stale = writer;
    stale.id = BindingId::new(8).expect("other writer");
    assert_eq!(
        task.restart_after_exit(stale, key, attempt),
        Err(DomainError::NotReady)
    );
    stale.attempt.execution = attempt.execution;
    assert_eq!(
        task.restart_after_exit(stale, key, attempt),
        Err(DomainError::StaleExecution)
    );
    let mut wrong = [attempt; 6];
    wrong[0].execution.id = task.execution().id;
    wrong[1].execution.session = task.execution().session;
    wrong[2].execution.session.instance = InstanceId::new(12).expect("other instance");
    wrong[3].execution.generation = Generation::new(3).expect("skipped generation");
    wrong[4].execution.task = TaskId::new(2).expect("other task");
    wrong[5].number = Attempt::new(2).expect("not the first attempt");
    for invalid in wrong {
        assert_eq!(
            task.restart_after_exit(writer, key, invalid),
            Err(DomainError::StaleExecution)
        );
    }
}

#[test]
fn only_an_unanswered_replacement_with_the_same_inherited_source_can_restart_after_exit() {
    let original = saved();
    let writer = binding(&original);
    let key = choice().key();
    let sent = restarted();
    let previous = binding(&sent);
    let lost = sent.mark_uncertain(previous.attempt).expect("interrupted");
    let mut fresh = previous.attempt;
    fresh.execution.id = ExecutionId::new(100).expect("third");
    fresh.execution.generation = Generation::new(3).expect("next");
    fresh.execution.session.epoch = InstanceEpoch::new(6).expect("successor");
    let absent = lost
        .confirm_non_execution(NonExecution {
            attempt: previous.attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("absence");
    let held = lost.freeze_after_restore().expect("held");
    let removed = lost
        .remove(lost.execution().task, lost.control_version())
        .expect("removed")
        .0;
    let bound = lost.bind(previous).expect("delayed reply").0;
    for blocked in [sent, absent, held, removed, bound] {
        assert!(blocked.restart_after_exit(writer, key, fresh).is_err());
    }
    assert_eq!(
        lost.restart(writer, key, fresh, serial(1)),
        Err(DomainError::NotReady)
    );
    assert_eq!(lost.retry_restart(), Err(DomainError::NotReady));
    assert_eq!(
        lost.restart_after_exit(previous, key, fresh),
        Err(DomainError::StaleExecution)
    );
    let mut wrong = key;
    wrong.manifest_id = ManifestId::new(72).expect("other");
    assert_eq!(
        lost.restart_after_exit(writer, wrong, fresh),
        Err(DomainError::StaleExecution)
    );
    let next = lost
        .restart_after_exit(writer, key, fresh)
        .expect("inherit");
    assert_eq!(
        next.recorded_progress(),
        Some((progress(Completion::AllVerified), None))
    );
    assert_eq!(next.execution(), fresh.execution);
    assert_eq!(next.control_version(), lost.control_version());
    assert_eq!(next.revision().get(), lost.revision().get() + 1);
    assert_eq!(next.desired(), Desired::Paused);
    assert_eq!(next.selection(), Some(Pending(key)));
    assert!(next.rechecking() && next.writers().is_empty());
    assert_eq!(next.checkpoint_serial(), None);
    assert_eq!(next.confirmed_selection(), None);
}

#[test]
fn a_refusal_restores_the_prior_result_but_a_new_seal_replaces_it() -> Result<(), DomainError> {
    let (open, old, change) = pending();
    let writer = binding(&open);
    let recorded = Some((
        progress(Completion::WantedOnly),
        Some(old.selection_version()),
    ));
    assert_eq!(open.recorded_progress(), recorded);
    assert_eq!(open.progress(), None);
    let refused = open
        .reject_selection(writer, change.key())?
        .expect("refused");
    assert_eq!(refused.progress(), Some(progress(Completion::WantedOnly)));
    let changed = confirm(&open, &change);
    assert_eq!(changed.recorded_progress(), recorded);
    assert_eq!(changed.progress(), None);
    let next = replacement(&open).execution;
    for task in [open, changed.clone()] {
        let retired = task.retire(next, RetirementCompletion::Preserve)?;
        assert_eq!(retired.recorded_progress(), None);
    }
    let sealed = changed.checkpoint(
        writer,
        change.key(),
        serial(2),
        progress(Completion::Incomplete),
    )?;
    assert_eq!(sealed.progress(), Some(progress(Completion::Incomplete)));
    assert_eq!(
        sealed.recorded_progress(),
        Some((
            progress(Completion::Incomplete),
            Some(change.selection_version())
        ))
    );
    Ok(())
}

#[test]
fn a_new_queued_choice_cannot_reuse_the_previous_result_at_version_one() -> Result<(), DomainError>
{
    let (open, old, change) = pending();
    let settled = open
        .reject_selection(binding(&open), change.key())?
        .expect("rejected");
    let queued = settled.retire(
        replacement(&settled).execution,
        RetirementCompletion::Preserve,
    )?;
    assert_eq!(queued.progress(), Some(progress(Completion::WantedOnly)));
    let fresh = Selection::new(change.manifest(), change.manifest_id(), change.files())?;
    assert_eq!(fresh.key(), old.key());
    assert_ne!(fresh.files(), old.files());
    let replaced = submit(&queued, &fresh);
    assert_eq!(replaced.recorded_progress(), None);
    assert_eq!(replaced.progress(), None);
    assert_eq!(
        replaced.rebuild_selection_progress(progress(Completion::WantedOnly), None),
        Err(DomainError::InvalidSelection)
    );
    Ok(())
}
