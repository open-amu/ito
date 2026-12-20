//! Removal must honor delivery obligations even when the control version has not changed.

use super::*;
use crate::fixtures::{REMOVE, binding, dispatched, ready};
use ito_domain::{ControlVersion, Desired, Removal, TaskId, TransitionError};
use ito_ports::store::{Claim, Write};

#[test]
fn removal_depends_on_the_delivery_not_just_the_user_version() {
    let binding = binding();
    let sent = dispatched();
    let uncertain = sent.mark_uncertain(binding.attempt).expect("lost reply");
    let (bound, _) = sent.bind(binding).expect("binding");
    for (current, obligation) in [
        (ready(), Removal::SupersedeCreate),
        (sent, Removal::Reconcile(binding.attempt)),
        (uncertain, Removal::Reconcile(binding.attempt)),
        (bound, Removal::Stop(binding.id)),
    ] {
        let plan = plan_remove(REMOVE, Some(&current)).expect("legal removal");
        assert_eq!(plan.expected(), Some(&current));
        assert_eq!(plan.expected_claim(), Claim::held_by(&current));
        assert_eq!(plan.write(), &Write::Remove(REMOVE.request, obligation));
        assert_eq!(plan.next().desired(), Desired::Removed);
        assert_eq!(plan.next().control_version().get(), 2);
        assert_eq!(plan.next().revision().get(), current.revision().get() + 1);
    }
}

#[test]
fn different_task_stale_version_and_terminal_intent_have_distinct_failures() {
    assert_eq!(plan_remove(REMOVE, None), Err(PlanError::TaskNotFound));
    let task = ready();
    let other = Remove {
        task: TaskId::new(99).expect("other task"),
        ..REMOVE
    };
    assert_eq!(
        plan_remove(other, Some(&task)),
        Err(TransitionError::TaskMismatch.into())
    );

    let (removed, _) = task
        .remove(REMOVE.task, REMOVE.expected)
        .expect("first removal");
    let actual = removed.control_version();
    assert_eq!(
        plan_remove(REMOVE, Some(&removed)),
        Err(TransitionError::VersionConflict {
            expected: ControlVersion::INITIAL,
            actual
        }
        .into())
    );
    let repeated = Remove {
        expected: actual,
        ..REMOVE
    };
    assert_eq!(
        plan_remove(repeated, Some(&removed)),
        Err(TransitionError::AlreadyRemoved.into())
    );
}
