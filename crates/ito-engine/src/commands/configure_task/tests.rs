//! Setting edits preserve delivery, restore and suspension duties.

use super::plan_configure_task;
use crate::{
    PlanError,
    fixtures::{ASSIGNMENT, live_tasks, ready},
};
use ito_domain::{DomainError, RequestId, SharingGoal, SharingPolicy, Task, TaskId, TaskLimits};
use ito_ports::{
    acceptance::{Command, ConfigureTask, QueueMove, TaskSetting},
    sharing::SharingIntent,
    sources::TrackerBatch,
    store::{Claim, Write},
};

fn sharing(policy: SharingPolicy) -> TaskSetting {
    TaskSetting::Sharing(SharingIntent::new(&policy))
}

fn configure(task: &Task, setting: TaskSetting) -> ConfigureTask {
    ConfigureTask {
        request: RequestId::new(41).expect("edit"),
        task: ASSIGNMENT.task,
        expected: task.control_version(),
        setting,
    }
}

#[test]
fn each_live_delivery_preserves_the_writer_and_run_intent_across_settings() {
    for running in live_tasks() {
        let paused = running
            .pause(ASSIGNMENT.task, running.control_version())
            .expect("pause");
        for current in [&running, &paused] {
            for setting in [
                sharing(SharingPolicy::Disabled),
                sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
                TaskSetting::Queue(QueueMove::Front),
                TaskSetting::Queue(QueueMove::Back),
                TaskSetting::Queue(QueueMove::Before(TaskId::new(42).expect("anchor"))),
                TaskSetting::Limits(TaskLimits::new(Some(1), Some(1024), None).expect("limit")),
                TaskSetting::Trackers(TrackerBatch::new(1, [4; 32]).expect("tag")),
                TaskSetting::Trackers(TrackerBatch::of(None)),
            ] {
                let command = configure(current, setting);
                assert_eq!(
                    Command::ConfigureTask(command.clone()).id(),
                    command.request
                );
                let plan = plan_configure_task(command.clone(), Some(current)).expect("edit");
                let claim = Claim::held_by(current);
                assert!(plan.matches(Some(current), claim));
                assert!(!plan.matches(Some(current), Claim::Free(current.download().output)));
                assert_eq!(plan.stop_targets().count(), 0);
                assert_eq!(plan.reconciliation_keys().count(), 0);
                assert_eq!(
                    plan.write(),
                    &Write::ConfigureTask(command.request, command.setting.clone())
                );
                let next = plan.next();
                assert_eq!(
                    next.control_version().get(),
                    current.control_version().get() + 1
                );
                assert_eq!(next.revision().get(), current.revision().get() + 1);
                assert_eq!(next.writers(), current.writers());
                assert_eq!(next.execution(), current.execution());
                assert_eq!(next.download(), current.download());
                assert_eq!(next.checkpoint_serial(), current.checkpoint_serial());
                assert_eq!(next.desired(), current.desired());
                assert_eq!(next.selection(), current.selection());
                assert_eq!(next.creation(), current.creation());
                assert_eq!(next.is_frozen(), current.is_frozen());
                assert!(!plan.matches(Some(next), claim));
                assert_eq!(
                    plan_configure_task(command.clone(), Some(next)),
                    Err(DomainError::VersionConflict {
                        expected: command.expected,
                        actual: next.control_version(),
                    }
                    .into())
                );
            }
            let removed = current
                .remove(ASSIGNMENT.task, current.control_version())
                .expect("remove")
                .0;
            assert_eq!(
                plan_configure_task(
                    configure(&removed, sharing(SharingPolicy::Disabled)),
                    Some(&removed)
                ),
                Err(DomainError::AlreadyRemoved.into())
            );
        }
    }
}

#[test]
fn admission_requires_a_visible_target_and_refuses_every_completed_seed_policy() {
    let current = ready();
    let command = configure(&current, sharing(SharingPolicy::Disabled));
    assert_eq!(
        plan_configure_task(command.clone(), None),
        Err(PlanError::TaskNotFound)
    );
    let foreign = ConfigureTask {
        task: TaskId::new(42).expect("foreign"),
        ..command
    };
    assert_eq!(
        plan_configure_task(foreign, Some(&current)),
        Err(DomainError::TaskMismatch.into())
    );
    for policy in [
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingPolicy::Always(SharingGoal::MANUAL_STOP),
    ] {
        assert_eq!(
            plan_configure_task(configure(&current, sharing(policy)), Some(&current)),
            Err(DomainError::InvalidSharingGoal.into())
        );
    }
}

#[test]
fn a_queue_move_never_anchors_on_its_own_task() {
    let current = ready();
    let command = configure(
        &current,
        TaskSetting::Queue(QueueMove::Before(ASSIGNMENT.task)),
    );
    assert_eq!(
        plan_configure_task(command, Some(&current)),
        Err(DomainError::TaskMismatch.into())
    );
}
