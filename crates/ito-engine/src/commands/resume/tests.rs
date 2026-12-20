//! Resume restores run intent without authorizing another create or bypassing a freeze.

use ito_domain::{ControlEffect, Desired, RequestId, TaskId, TransitionError};
use ito_ports::store::{Claim, Write};

use super::*;
use crate::fixtures::{ASSIGNMENT, REMOVE, live_tasks, ready};

fn resume(current: &Task) -> Resume {
    Resume {
        request: RequestId::new(4).expect("resume request"),
        task: ASSIGNMENT.task,
        expected: current.control_version(),
    }
}

#[test]
fn resuming_keeps_dispatch_history_and_only_unblocks_verified_unfrozen_writers() {
    for running in live_tasks() {
        let mut paused = running
            .pause(ASSIGNMENT.task, running.control_version())
            .expect("paused");
        for writer in running.writers().bindings() {
            paused = paused.observed_pause(writer, true).expect("observed pause");
        }
        let command = resume(&paused);
        let plan = plan_resume(command, Some(&paused)).expect("accept resume");
        assert!(plan.matches(Some(&paused), Claim::held_by(&paused)));
        assert_eq!(plan.write(), &Write::Resume(command.request));
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);

        let next = plan.next();
        assert_eq!(next.desired(), Desired::Run);
        assert_eq!(next.control_version().get(), 3);
        assert_eq!(next.revision().get(), paused.revision().get() + 1);
        assert_eq!(next.writers(), paused.writers());
        assert_eq!(next.creation(), paused.creation());
        for writer in paused.writers().bindings() {
            let action = (!paused.is_frozen()).then_some(ControlEffect::Resume);
            assert_eq!(next.binding_action(writer), action);
        }
    }
}

#[test]
fn resume_requires_a_visible_matching_task_and_fresh_paused_intent() {
    let running = ready();
    let initial = resume(&running);
    let paused = running
        .pause(initial.task, initial.expected)
        .expect("paused");
    let removed = running
        .remove(REMOVE.task, REMOVE.expected)
        .expect("removed")
        .0;
    let foreign = Resume {
        task: TaskId::new(99).expect("other task"),
        ..resume(&paused)
    };
    assert_eq!(plan_resume(initial, None), Err(PlanError::TaskNotFound));
    for (command, current, rejection) in [
        (foreign, &paused, TransitionError::TaskMismatch),
        (
            initial,
            &paused,
            TransitionError::VersionConflict {
                expected: initial.expected,
                actual: paused.control_version(),
            },
        ),
        (initial, &running, TransitionError::UnchangedIntent),
        (resume(&removed), &removed, TransitionError::AlreadyRemoved),
    ] {
        assert_eq!(plan_resume(command, Some(current)), Err(rejection.into()));
    }
}
