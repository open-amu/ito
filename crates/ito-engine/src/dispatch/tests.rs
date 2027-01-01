//! A queued create cannot authorize dispatch after its execution or output owner changes.

use super::*;
use crate::fixtures::{binding, ready};
use ito_domain::{DomainError, ExecutionId, OutputId};

#[test]
fn both_the_queue_entry_and_the_claim_must_match_the_task() {
    let task = ready();
    let attempt = binding().attempt;
    let output = task.download().output;
    let mut stale = attempt;
    stale.execution.id = ExecutionId::new(20).expect("another execution");

    for claim in [
        Claim::Unknown,
        Claim::Free(output),
        Claim::Held {
            output,
            owner: stale.execution,
        },
        Claim::Held {
            output: OutputId::new(21).expect("another output"),
            owner: attempt.execution,
        },
    ] {
        assert_eq!(
            plan_dispatch(&task, attempt, claim, None),
            Err(PlanError::OwnershipUnverified)
        );
    }
    assert_eq!(
        plan_dispatch(&task, stale, Claim::held_by(&task), None),
        Err(DomainError::StaleExecution.into())
    );
}

#[test]
fn recovery_schedules_a_paused_check_only_while_dispatch_remains_possible() {
    use crate::recovery::{RecoveryState, classify};
    use ito_domain::{
        Attempt, FileId, FileManifest, LayoutEntry, ManifestId, NonExecution, NonExecutionProof,
        Selection, Start,
    };
    use ito_ports::delivery::DeliverySnapshot;

    let attempt = binding().attempt;
    let owner = attempt.execution;
    let manifest = ManifestId::new(9).expect("manifest");
    let file_id = FileId::new(11).expect("file");
    let layout = FileManifest::new(manifest, 4, &[LayoutEntry::Payload { file_id, bytes: 1 }])
        .expect("layout");
    let choice = Selection::new(&layout, manifest, &[file_id]).expect("selection");
    let paused = Task::add(
        owner.task,
        owner.id,
        owner.session,
        ready().download(),
        Start::Paused,
        &choice,
    )
    .expect("add");
    let checking = paused
        .request_recheck(owner.task, paused.control_version())
        .expect("recheck");
    let sent = checking.dispatch(attempt).expect("grant");
    let lost = sent.mark_uncertain(attempt).expect("unknown");
    let retry = lost
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::IdempotencyRecord,
        })
        .expect("not applied");
    let grant = retry
        .dispatch(CreateAttempt {
            number: Attempt::new(2).expect("second"),
            ..attempt
        })
        .expect("retry");
    let mut writer = binding();
    writer.attempt.number = grant.last_attempt().expect("attempt");
    let bound = grant.bind(writer).expect("bound").0;
    let mut reply = DeliverySnapshot {
        claim: Claim::held_by(&bound),
        next: Attempt::new(3),
        task: bound,
        recovery_required: false,
        sharing_due: false,
        transfer: Default::default(),
        displaced: None,
    };
    assert_eq!(classify(&reply), RecoveryState::SelectionPending);
    reply.task = retry
        .resume(owner.task, retry.control_version())
        .expect("resume")
        .dispatch(writer.attempt)
        .expect("run");
    assert_eq!(classify(&reply), RecoveryState::Retained);
    let cancelled = retry
        .pause(owner.task, retry.control_version())
        .expect("cancel");
    for (task, eligible) in [
        (paused, false),
        (checking, true),
        (sent, false),
        (lost, false),
        (retry, true),
        (cancelled, false),
    ] {
        let mut snapshot = DeliverySnapshot {
            claim: Claim::held_by(&task),
            next: Attempt::new(task.last_attempt().map_or(1, |last| last.get() + 1)),
            task,
            recovery_required: false,
            sharing_due: false,
            transfer: Default::default(),
            displaced: None,
        };
        let expected = if eligible {
            RecoveryState::ReadyToCreate
        } else {
            RecoveryState::Retained
        };
        assert_eq!(classify(&snapshot), expected);
        let next = CreateAttempt {
            number: snapshot.next.expect("fresh number"),
            ..attempt
        };
        assert_eq!(
            plan_dispatch(&snapshot.task, next, snapshot.claim, None).is_ok(),
            eligible
        );
        snapshot.recovery_required = true;
        assert_eq!(classify(&snapshot), RecoveryState::Frozen);
        snapshot.recovery_required = false;
        snapshot.next = None;
        assert_eq!(classify(&snapshot), RecoveryState::Retained);
        snapshot.next = Some(next.number);
        snapshot.claim = Claim::Unknown;
        assert_eq!(classify(&snapshot), RecoveryState::Retained);
    }
}
