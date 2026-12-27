//! An accepted choice advances user history without claiming priority
//! confirmation, changing pause intent or issuing a second action.

use ito_domain::{
    ControlEffect, Desired, DomainError, FileId, FileManifest, LayoutEntry, ManifestId, RequestId,
    SelectionStatus, TaskId,
};
use ito_ports::store::{Claim, Write};

use super::*;
use crate::fixtures::{ASSIGNMENT, binding, dispatched, live_tasks};

fn command(current: &Task) -> Select {
    Select {
        request: RequestId::new(3).expect("select request"),
        task: ASSIGNMENT.task,
        expected: current.control_version(),
    }
}

fn choice() -> Selection {
    let manifest_id = ManifestId::new(4).expect("manifest");
    let first = FileId::new(5).expect("first file");
    let second = FileId::new(6).expect("second file");
    let entries = [
        LayoutEntry::Payload {
            file_id: first,
            bytes: 4,
        },
        LayoutEntry::Padding { bytes: 4 },
        LayoutEntry::Payload {
            file_id: second,
            bytes: 2,
        },
    ];
    let manifest = FileManifest::new(manifest_id, 8, &entries).expect("layout");
    Selection::new(&manifest, manifest_id, &[first]).expect("selected file")
}

#[test]
fn a_queued_choice_reaches_its_first_writer_without_a_fabricated_binding() {
    let ready = crate::fixtures::ready();
    let files = choice();
    let plan = plan_select(command(&ready), Some(&ready), &files).expect("queued choice");
    let selected = plan.next();
    assert_eq!(
        selected.selection(),
        Some(SelectionStatus::Pending(files.key()))
    );
    assert_eq!(selected.confirmed_selection(), None);
    assert_eq!(selected.writers(), ready.writers());
    assert_eq!(selected.control_version().get(), 2);
    assert_eq!(selected.revision().get(), 2);
    let dispatched = selected.dispatch(binding().attempt).expect("send");
    let bound = dispatched.bind(binding()).expect("answer").0;
    assert_eq!(
        bound.binding_action(binding()),
        Some(ControlEffect::Select(files.key()))
    );
}

#[test]
fn only_a_fresh_task_or_verified_unfrozen_binding_accepts_the_first_selection() {
    let choice = choice();
    let bound = dispatched().bind(binding()).expect("writer").0;
    let paused = bound
        .pause(ASSIGNMENT.task, bound.control_version())
        .expect("pause");
    let restored = bound.freeze_after_restore().expect("restore");
    for current in live_tasks().into_iter().chain([paused.clone(), restored]) {
        let command = command(&current);
        let result = plan_select(command, Some(&current), &choice);
        let queued = current == crate::fixtures::ready();
        if current != bound && current != paused && !queued {
            assert_eq!(result, Err(PlanError::Domain(DomainError::NotReady)));
            continue;
        }
        let plan = result.expect("accept selection");
        assert!(plan.matches(Some(&current), Claim::held_by(&current)));
        assert!(!plan.matches(Some(&current), Claim::Free(current.download().output)));
        assert_eq!(
            plan.write(),
            &Write::Select(command.request, choice.clone())
        );
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);
        let next = plan.next();
        assert_eq!(
            next.selection(),
            Some(SelectionStatus::Pending(choice.key()))
        );
        assert_eq!(
            next.control_version().get(),
            current.control_version().get() + 1
        );
        assert_eq!(next.revision().get(), current.revision().get() + 1);
        assert_eq!(next.desired(), current.desired());
        assert_eq!(next.writers(), current.writers());
        if queued {
            assert_eq!(next.binding_action(binding()), None);
            continue;
        }
        let action = if current.desired() == Desired::Paused {
            ControlEffect::Pause
        } else {
            ControlEffect::Select(choice.key())
        };
        assert_eq!(next.binding_action(binding()), Some(action));
    }
}

#[test]
fn selection_requires_a_visible_task_a_fresh_version_and_a_settled_previous_choice() {
    let choice = choice();
    let current = dispatched().bind(binding()).expect("writer").0;
    let first = command(&current);
    let foreign = Select {
        task: TaskId::new(99).expect("other task"),
        ..first
    };
    let removed = current
        .remove(first.task, first.expected)
        .expect("removed")
        .0;
    let pending = current
        .select(first.task, first.expected, &choice)
        .expect("pending");
    let readback = choice
        .confirm(
            choice.manifest(),
            choice.selection_version(),
            &[true, false, false],
        )
        .expect("priority readback");
    let confirmed = pending
        .confirm_selection(binding(), &readback)
        .expect("correlated")
        .expect("new confirmation");
    assert_eq!(
        plan_select(first, None, &choice),
        Err(PlanError::TaskNotFound)
    );
    for (request, task, rejection) in [
        (foreign, &current, DomainError::TaskMismatch),
        (
            first,
            &pending,
            DomainError::VersionConflict {
                expected: first.expected,
                actual: pending.control_version(),
            },
        ),
        (command(&removed), &removed, DomainError::AlreadyRemoved),
        (command(&pending), &pending, DomainError::NotReady),
        (
            command(&confirmed),
            &confirmed,
            DomainError::UnchangedIntent,
        ),
    ] {
        assert_eq!(
            plan_select(request, Some(task), &choice),
            Err(rejection.into())
        );
    }

    let next = choice
        .replace(
            choice.manifest_id(),
            choice.selection_version(),
            &[FileId::new(6).expect("second file")],
        )
        .expect("next choice");
    assert_eq!(
        plan_select(first, Some(&current), &next),
        Err(DomainError::SelectionConflict.into())
    );
    let plan = plan_select(command(&confirmed), Some(&confirmed), &next).expect("replace");
    assert!(!plan.matches(Some(&pending), Claim::held_by(&pending)));
    assert_eq!(
        plan.next().selection(),
        Some(SelectionStatus::Pending(next.key()))
    );
    assert_eq!(
        plan.next().binding_action(binding()),
        Some(ControlEffect::Select(next.key()))
    );
}
