//! A refusal retires only the named request. Rechecking a restored writer
//! cannot bring back a stale confirmation or reuse a retired version.

use super::*;
use crate::{Binding, ControlEffect, CreateOutcome, Revision, SelectionKey};

fn submit(task: &Task, choice: &Selection) -> Task {
    task.select(task.execution().task, task.control_version(), choice)
        .expect("fresh command")
}

fn confirm(task: &Task, choice: &Selection) -> Task {
    let manifest = choice.manifest();
    let enabled = choice.priorities(manifest).expect("mapping");
    let proof = choice
        .confirm(manifest, choice.selection_version(), &enabled)
        .expect("full readback");
    task.confirm_selection(binding(task), &proof)
        .expect("writer")
        .expect("first observation")
}

fn reject(task: &Task, choice: &Selection) -> Task {
    let writer = binding(task);
    let next = task
        .reject_selection(writer, choice.key())
        .expect("matching writer")
        .expect("pending choice");
    assert_eq!(next.revision().get(), task.revision().get() + 1);
    assert_eq!(next.control_version(), task.control_version());
    assert_eq!(next.latest_selection(), task.latest_selection());
    assert_eq!(next.confirmed_selection(), task.confirmed_selection());
    assert_eq!(next.writers(), task.writers());
    assert_eq!(next.desired(), task.desired());
    assert_eq!(next.reject_selection(writer, choice.key()), Ok(None));
    next
}

fn replacement() -> (Selection, Selection, Task) {
    let manifest_id = ManifestId::new(9).expect("manifest");
    let [first, second] = [11, 12].map(|id| FileId::new(id).expect("file"));
    let slots = [first, second].map(|file_id| LayoutEntry::Payload { file_id, bytes: 4 });
    let layout = FileManifest::new(manifest_id, 4, &slots).expect("layout");
    let initial = Selection::new(&layout, manifest_id, &[first]).expect("initial");
    let confirmed = confirm(&submit(&bound(), &initial), &initial);
    let next = initial
        .replace(manifest_id, initial.selection_version(), &[second])
        .expect("replacement");
    let pending = submit(&confirmed, &next);
    assert_eq!(pending.confirmed_selection(), Some(initial.key()));
    assert_eq!(pending.selection(), Some(Pending(next.key())));
    assert_eq!(pending.latest_selection(), Some(next.key()));
    (initial, next, pending)
}

#[test]
fn retrying_the_same_files_after_refusal_uses_a_new_key_and_ignores_late_replies() {
    let task = bound();
    let writer = binding(&task);
    let initial = choice();
    let pending = submit(&task, &initial);
    let rejected = reject(&pending, &initial);
    assert_eq!(rejected.selection(), None);
    assert_eq!(rejected.confirmed_selection(), None);
    assert_eq!(rejected.latest_selection(), Some(initial.key()));
    assert_eq!(rejected.binding_action(writer), None);
    assert_eq!(
        rejected.select(task.execution().task, rejected.control_version(), &initial),
        Err(DomainError::SelectionConflict)
    );
    let retry = Selection::after_rejection(initial.manifest(), initial.key(), initial.files())
        .expect("retry");
    assert_eq!(retry.selection_version().get(), 2);
    let active = submit(&rejected, &retry);
    let late = initial
        .confirm(initial.manifest(), initial.selection_version(), &[true])
        .expect("old proof");
    for task in [&rejected, &active] {
        assert_eq!(task.reject_selection(writer, initial.key()), Ok(None));
        assert_eq!(task.confirm_selection(writer, &late), Ok(None));
    }
    assert_eq!(
        active.binding_action(writer),
        Some(ControlEffect::Select(retry.key()))
    );
    let confirmed = confirm(&active, &retry);
    assert_eq!(confirmed.selection(), Some(Confirmed(retry.key())));
    assert_eq!(confirmed.reject_selection(writer, retry.key()), Ok(None));
}

#[test]
fn a_refused_replacement_keeps_the_previous_choice_but_consumes_its_own_version() {
    let (initial, next, pending) = replacement();
    let writer = binding(&pending);
    let paused = pending
        .pause(pending.execution().task, pending.control_version())
        .expect("pause");
    let rejected = reject(&paused, &next);
    assert_eq!(rejected.selection(), Some(Confirmed(initial.key())));
    assert_eq!(rejected.latest_selection(), Some(next.key()));
    assert_eq!(rejected.binding_action(writer), Some(ControlEffect::Pause));
    let id = pending.execution().task;
    assert_eq!(
        rejected.select(id, rejected.control_version(), &next),
        Err(DomainError::SelectionConflict)
    );
    let retry =
        Selection::after_rejection(next.manifest(), next.key(), next.files()).expect("retry");
    assert_eq!(retry.selection_version().get(), 3);
    let confirmed = confirm(&submit(&rejected, &retry), &retry);
    assert_eq!(confirmed.confirmed_selection(), Some(retry.key()));
    assert_eq!(confirmed.selection(), Some(Confirmed(retry.key())));
}

#[test]
fn rechecking_the_confirmed_files_skips_a_rejected_replacement_version() {
    let (initial, next, pending) = replacement();
    let fallback = reject(&pending, &next);
    let latest = fallback.latest_selection().expect("rejected version");
    let recheck = initial.for_recheck(latest).expect("retry original files");
    assert_eq!(recheck.files(), initial.files());
    assert_eq!(recheck.selection_version().get(), 3);
    let active = submit(&fallback, &recheck);
    assert_eq!(active.confirmed_selection(), Some(initial.key()));
    assert_eq!(active.selection(), Some(Pending(recheck.key())));
    assert_eq!(
        active.binding_action(binding(&active)),
        Some(ControlEffect::Select(recheck.key()))
    );
    let verified = confirm(&active, &recheck);
    assert_eq!(verified.selection(), Some(Confirmed(recheck.key())));
    assert_eq!(verified.latest_selection(), Some(recheck.key()));
}

#[test]
fn a_restore_rechecks_only_the_effective_choice_and_never_renumbers_it() {
    let (initial, next, pending) = replacement();
    let fallback = reject(&pending, &next);
    let writer = binding(&pending);
    let held = fallback.freeze_after_restore().expect("hold");
    assert_eq!(held.latest_selection(), Some(next.key()));
    assert_eq!(held.confirmed_selection(), None);
    assert_eq!(held.selection(), Some(Pending(initial.key())));
    assert_eq!(held.reject_selection(writer, initial.key()), Ok(None));
    let verified = held.verify_restore(&[]).expect("survey");
    assert_eq!(
        verified.binding_action(writer),
        Some(ControlEffect::Select(initial.key()))
    );
    assert_eq!(verified.reject_selection(writer, next.key()), Ok(None));
    let refused = reject(&verified, &initial);
    assert_eq!(refused.selection(), None);
    let confirmed = confirm(&verified, &initial);
    assert_eq!(confirmed.selection(), Some(Confirmed(initial.key())));
    let retry =
        Selection::after_rejection(next.manifest(), next.key(), next.files()).expect("retry");
    for task in [confirmed, refused] {
        assert_eq!(task.latest_selection(), Some(next.key()));
        assert_eq!(
            submit(&task, &retry).selection(),
            Some(Pending(retry.key()))
        );
    }
    let held = pending
        .freeze_after_restore()
        .expect("hold during replacement");
    assert_eq!(held.selection(), Some(Pending(next.key())));
    assert_eq!(held.confirmed_selection(), None);
    let refused = reject(&held.verify_restore(&[]).expect("survey"), &next);
    assert_eq!(refused.selection(), None);
    assert_eq!(refused.latest_selection(), Some(next.key()));
}

#[test]
fn only_a_correlated_refusal_on_an_active_writer_can_restore_a_previous_choice() {
    let (initial, next, pending) = replacement();
    let writer = binding(&pending);
    let other = Binding {
        id: BindingId::new(22).expect("other"),
        ..writer
    };
    let wrong_manifest = SelectionKey {
        manifest_id: ManifestId::new(1).expect("other"),
        ..next.key()
    };
    assert_eq!(
        pending.reject_selection(other, next.key()),
        Err(DomainError::StaleExecution)
    );
    assert_eq!(pending.reject_selection(writer, initial.key()), Ok(None));
    assert_eq!(pending.reject_selection(writer, wrong_manifest), Ok(None));
    let removed = super::super::remove(&pending).expect("retired").0;
    let conflict = pending
        .compare_create_outcome(writer.attempt, CreateOutcome::Bound(other.id))
        .expect("same attempt")
        .expect("quarantine")
        .0;
    for retired in [removed, conflict] {
        assert_eq!(retired.reject_selection(writer, next.key()), Ok(None));
        assert_eq!(retired.selection(), Some(Pending(next.key())));
    }
    let exhausted = Task {
        revision: Revision::MAX,
        ..pending
    };
    assert_eq!(
        exhausted.reject_selection(writer, next.key()),
        Err(DomainError::VersionExhausted)
    );
    assert_eq!(exhausted.selection(), Some(Pending(next.key())));
}
