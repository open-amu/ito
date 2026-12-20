//! A storage adapter receives a validated proposal and rechecks it against live facts.

#[path = "commit_plan/authority.rs"]
mod authority;

use ito_domain::{
    Attempt, ControlVersion, CreateAttempt, Download, ExecutionId, InstanceEpoch, InstanceId,
    OutputId, RequestId, Session, SourceId, Task, TaskId, TransitionError,
};
use ito_ports::{
    acceptance::Remove,
    store::{Claim, CommitPlan},
};

fn snapshot(epoch: u64) -> Task {
    Task::new(
        TaskId::new(1).expect("task"),
        ExecutionId::new(2).expect("execution"),
        Session {
            instance: InstanceId::new(3).expect("instance"),
            epoch: InstanceEpoch::new(epoch).expect("epoch"),
        },
        Download {
            source: SourceId::new(4).expect("source"),
            output: OutputId::new(5).expect("output"),
        },
    )
}

fn remove(task: &Task) -> Remove {
    Remove {
        request: RequestId::new(6).expect("request"),
        task: task.execution().task,
        expected: task.control_version(),
    }
}

#[test]
fn constructors_cannot_retarget_a_stale_command_or_delivery() {
    let task = snapshot(1);
    let wrong_task = Remove {
        task: TaskId::new(7).expect("other task"),
        ..remove(&task)
    };
    assert_eq!(
        CommitPlan::remove(&task, wrong_task),
        Err(TransitionError::TaskMismatch)
    );

    let stale = Remove {
        expected: ControlVersion::new(2).expect("version"),
        ..remove(&task)
    };
    assert_eq!(
        CommitPlan::remove(&task, stale),
        Err(TransitionError::VersionConflict {
            expected: stale.expected,
            actual: task.control_version(),
        })
    );

    let other_session = CreateAttempt {
        execution: snapshot(2).execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    assert_eq!(
        CommitPlan::dispatch(&task, other_session),
        Err(TransitionError::StaleExecution)
    );
}

#[test]
fn snapshot_and_output_owner_are_independent_preconditions() {
    let task = snapshot(1);
    let other = snapshot(2);
    let plan = CommitPlan::remove(&task, remove(&task)).expect("valid removal");
    let claim = Claim::held_by(&task);
    assert!(plan.matches(Some(&task), claim));
    assert!(!plan.matches(Some(&other), claim));
    assert!(!plan.matches(Some(&task), Claim::held_by(&other)));
    let wrong_output = Claim::Held {
        owner: task.execution(),
        output: OutputId::new(8).expect("other output"),
    };
    assert!(!plan.matches(Some(&task), wrong_output));
    assert!(!plan.matches(Some(plan.next()), claim));
}
