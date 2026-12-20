//! Pause changes intent without fabricating a writer observation or retiring a delivery.

use ito_domain::{ControlEffect, Desired, RequestId, TaskId, TransitionError};
use ito_ports::store::{Claim, Write};

use super::*;
use crate::fixtures::{ASSIGNMENT, REMOVE, binding, live_tasks, ready};

fn pause(current: &Task) -> Pause {
    Pause {
        request: RequestId::new(3).expect("pause request"),
        task: ASSIGNMENT.task,
        expected: current.control_version(),
    }
}

#[test]
fn pausing_a_live_task_preserves_every_delivery_and_writer_observation() {
    for current in live_tasks() {
        let command = pause(&current);
        let plan = plan_pause(command, Some(&current)).expect("accept pause");
        assert!(plan.matches(Some(&current), Claim::held_by(&current)));
        assert_eq!(plan.write(), &Write::Pause(command.request));
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);

        let next = plan.next();
        assert_eq!(next.desired(), Desired::Paused);
        assert_eq!(next.control_version().get(), 2);
        assert_eq!(next.revision().get(), current.revision().get() + 1);
        assert_eq!(next.writers(), current.writers());
        assert_eq!(next.creation(), current.creation());
        assert_eq!(
            next.dispatch(binding().attempt),
            Err(TransitionError::NotReady)
        );
        for writer in current.writers().bindings() {
            assert_eq!(next.binding_action(writer), Some(ControlEffect::Pause));
        }
    }
}

#[test]
fn pause_requires_a_visible_matching_task_and_fresh_running_intent() {
    let running = ready();
    let first = pause(&running);
    let paused = running.pause(first.task, first.expected).expect("paused");
    let removed = running
        .remove(REMOVE.task, REMOVE.expected)
        .expect("removed")
        .0;
    let foreign = Pause {
        task: TaskId::new(99).expect("other task"),
        ..first
    };
    assert_eq!(plan_pause(first, None), Err(PlanError::TaskNotFound));
    for (command, current, rejection) in [
        (foreign, &running, TransitionError::TaskMismatch),
        (
            first,
            &paused,
            TransitionError::VersionConflict {
                expected: first.expected,
                actual: paused.control_version(),
            },
        ),
        (pause(&paused), &paused, TransitionError::UnchangedIntent),
        (pause(&removed), &removed, TransitionError::AlreadyRemoved),
    ] {
        assert_eq!(plan_pause(command, Some(current)), Err(rejection.into()));
    }
}
