//! A policy edit preserves delivery, restore and suspension duties.

use super::plan_configure_sharing;
use crate::{
    PlanError,
    fixtures::{ASSIGNMENT, live_tasks, ready},
};
use ito_domain::{DomainError, RequestId, SharingGoal, SharingPolicy, Task, TaskId};
use ito_ports::{
    acceptance::{Command, ConfigureSharing},
    sharing::SharingIntent,
    store::{Claim, Write},
};

fn configure(task: &Task, policy: SharingPolicy) -> ConfigureSharing {
    ConfigureSharing {
        request: RequestId::new(41).expect("policy"),
        task: ASSIGNMENT.task,
        expected: task.control_version(),
        policy: SharingIntent::new(&policy),
    }
}

#[test]
fn every_live_delivery_can_set_a_policy_without_changing_the_writer_or_run_intent() {
    for running in live_tasks() {
        let paused = running
            .pause(ASSIGNMENT.task, running.control_version())
            .expect("pause");
        for current in [&running, &paused] {
            for policy in [
                SharingPolicy::Disabled,
                SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS),
            ] {
                let command = configure(current, policy);
                assert_eq!(Command::ConfigureSharing(command).id(), command.request);
                let plan = plan_configure_sharing(command, Some(current)).expect("policy");
                let claim = Claim::held_by(current);
                assert!(plan.matches(Some(current), claim));
                assert!(!plan.matches(Some(current), Claim::Free(current.download().output)));
                assert_eq!(plan.stop_targets().count(), 0);
                assert_eq!(plan.reconciliation_keys().count(), 0);
                assert_eq!(
                    plan.write(),
                    &Write::ConfigureSharing(command.request, command.policy)
                );
                let next = plan.next();
                assert_eq!(
                    next.control_version().get(),
                    current.control_version().get() + 1
                );
                assert_eq!(next.revision().get(), current.revision().get() + 1);
                assert_eq!(next.writers(), current.writers());
                assert_eq!(next.desired(), current.desired());
                assert_eq!(next.selection(), current.selection());
                assert_eq!(next.creation(), current.creation());
                assert_eq!(next.is_frozen(), current.is_frozen());
                assert!(!plan.matches(Some(next), claim));
                assert_eq!(
                    plan_configure_sharing(command, Some(next)),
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
                plan_configure_sharing(
                    configure(&removed, SharingPolicy::Disabled),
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
    let command = configure(&current, SharingPolicy::Disabled);
    assert_eq!(
        plan_configure_sharing(command, None),
        Err(PlanError::TaskNotFound)
    );
    let foreign = ConfigureSharing {
        task: TaskId::new(42).expect("foreign"),
        ..command
    };
    assert_eq!(
        plan_configure_sharing(foreign, Some(&current)),
        Err(DomainError::TaskMismatch.into())
    );
    for policy in [
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingPolicy::Always(SharingGoal::MANUAL_STOP),
    ] {
        assert_eq!(
            plan_configure_sharing(configure(&current, policy), Some(&current)),
            Err(DomainError::InvalidSharingGoal.into())
        );
    }
}
