//! A control step must establish both writer identity and output ownership.
//! Neither a valid claim nor a matching task ID can stand in for the other.

use core::num::NonZeroU64;

use ito_domain::{BindingId, DomainError, ExecutionId, Task};
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId, Selection};
use ito_ports::control::ActionKind;
use ito_ports::store::{Claim, History, ProfileId, StoreEpoch};

use super::*;
use crate::fixtures::{binding, dispatched};

fn bound() -> Task {
    dispatched().bind(binding()).expect("correlated").0
}

fn snapshot(task: Task) -> ControlSnapshot {
    ControlSnapshot {
        claim: Claim::held_by(&task),
        pending: None,
        inspection_slots: 0,
        retired: false,
        recovery_required: false,
        task,
    }
}

fn inspect(binding: Binding) -> Action {
    Action {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(2).expect("history"),
        },
        binding,
        id: NonZeroU64::MIN,
        kind: ActionKind::Pause,
        legacy_stop_attempt: None,
    }
}

#[test]
fn mismatched_facts_cannot_overtake_or_inspect_another_writers_action() {
    let writer = binding();
    let other = Binding {
        id: BindingId::new(7).expect("another writer"),
        ..writer
    };
    assert_eq!(
        plan_control(other, snapshot(bound())),
        Err(PlanError::UnmatchedBinding)
    );
    let mut foreign = writer;
    foreign.attempt.execution.id = ExecutionId::new(11).expect("another execution");
    assert_eq!(
        plan_control(foreign, snapshot(bound())),
        Err(PlanError::Domain(DomainError::StaleExecution))
    );

    let mut wrong_action = snapshot(bound());
    wrong_action.pending = Some(Pending::Inspect {
        action: inspect(other),
        offset: 0,
    });
    assert_eq!(
        plan_control(writer, wrong_action),
        Err(PlanError::UnmatchedBinding)
    );
    let mut missing_owner = snapshot(bound());
    missing_owner.claim = Claim::Unknown;
    missing_owner.pending = Some(Pending::Inspect {
        action: inspect(writer),
        offset: 0,
    });
    assert_eq!(
        plan_control(writer, missing_owner),
        Err(PlanError::OwnershipUnverified)
    );
}

#[test]
fn profile_barrier_blocks_resume_without_hiding_an_outstanding_inspection() {
    let writer = binding();
    let paused = bound()
        .observed_pause(writer, true)
        .expect("verified effect");
    let mut held = snapshot(paused.clone());
    held.recovery_required = true;
    assert_eq!(plan_control(writer, held), Ok(Work::Idle));

    let pending = inspect(writer);
    let mut held = snapshot(paused.clone());
    held.recovery_required = true;
    held.pending = Some(Pending::Inspect {
        action: pending,
        offset: 0,
    });
    assert_eq!(
        plan_control(writer, held),
        Ok(Work::Inspect {
            action: pending,
            offset: 0
        })
    );

    let Work::Dispatch(action) = plan_control(writer, snapshot(paused)).expect("verified") else {
        panic!("resume becomes eligible after verification")
    };
    assert_eq!(action.kind(), ActionKind::Resume);
    assert_eq!(action.binding(), writer);
}

#[test]
fn only_a_verified_stop_can_interrupt_a_selection_after_its_sender_finishes() {
    let writer = binding();
    let file_id = FileId::new(3).expect("file");
    let manifest_id = ManifestId::new(4).expect("manifest");
    let manifest = FileManifest::new(
        manifest_id,
        4,
        &[LayoutEntry::Payload { file_id, bytes: 7 }],
    )
    .expect("layout");
    let choice = Selection::new(&manifest, manifest_id, &[file_id]).expect("choice");
    let task = bound();
    let task_id = task.execution().task;
    let selected = task
        .select(task_id, task.control_version(), &choice)
        .expect("select");
    let kind = ActionKind::Select(choice.key());
    let plan = plan_control(writer, snapshot(selected.clone())).expect("authorized");
    let Work::Dispatch(proposal) = plan else {
        panic!("new selection must be eligible");
    };
    assert_eq!(proposal.kind(), kind);
    let mut held = snapshot(selected.clone());
    held.recovery_required = true;
    assert_eq!(plan_control(writer, held), Ok(Work::Idle));

    let action = Action {
        kind,
        ..inspect(writer)
    };
    let paused = selected
        .pause(task_id, selected.control_version())
        .expect("pause");
    let removed = selected
        .remove(task_id, selected.control_version())
        .expect("remove")
        .0;
    let mut wrong_key = choice.key();
    wrong_key.manifest_id = ManifestId::new(7).expect("foreign manifest");
    for (prior, offset) in [
        (action, 1),
        (
            Action {
                kind: ActionKind::Select(wrong_key),
                ..action
            },
            0,
        ),
        (
            Action {
                legacy_stop_attempt: Some(writer.attempt.number),
                ..action
            },
            0,
        ),
    ] {
        let pending = Pending::Inspect {
            action: prior,
            offset,
        };
        assert_eq!(Proposal::for_pending(&removed, writer, Some(pending)), None);
    }
    for (task, next) in [(paused, ActionKind::Pause), (removed, ActionKind::Stop)] {
        let mut waiting = snapshot(task.clone());
        waiting.pending = Some(Pending::Dispatching);
        assert_eq!(plan_control(writer, waiting), Ok(Work::Idle));
        let mut query = snapshot(task.clone());
        query.recovery_required = true;
        query.pending = Some(Pending::Inspect { action, offset: 0 });
        assert_eq!(
            plan_control(writer, query),
            Ok(Work::Inspect { action, offset: 0 })
        );
        for kind in [
            ActionKind::Pause,
            ActionKind::Resume,
            ActionKind::Stop,
            action.kind,
        ] {
            let prior = Action { kind, ..action };
            let mut ready = snapshot(task.clone());
            ready.pending = Some(Pending::Inspect {
                action: prior,
                offset: 0,
            });
            let work = plan_control(writer, ready).expect("verified");
            if next == ActionKind::Stop && kind == action.kind {
                let Work::Dispatch(stop) = work else {
                    panic!("removal must not wait for priority verification");
                };
                assert_eq!(stop.kind(), ActionKind::Stop);
                assert_eq!(stop.interrupted_selection(), Some(prior));
            } else {
                assert_eq!(
                    work,
                    Work::Inspect {
                        action: prior,
                        offset: 0
                    }
                );
            }
        }
        let Work::Dispatch(proposal) = plan_control(writer, snapshot(task)).expect("resolved")
        else {
            panic!("intent must survive selection delivery");
        };
        assert_eq!(proposal.kind(), next);
    }
}
