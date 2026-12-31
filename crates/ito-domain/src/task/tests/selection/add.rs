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
