//! A valid proposal still requires one of the permitted transaction entry points.

#[path = "authority/checkpoint.rs"]
mod checkpoint;

use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, CreateOutcome, CreateRejection, DomainError,
    FileId, FileManifest, LayoutEntry, ManifestId, NonExecution, NonExecutionProof, RejectionCode,
    RequestId, Selection, Task,
};
use ito_ports::{
    acceptance::{
        Assignment, ConfigureTask, Create, Pause, QueueMove, Resume, Select, TaskSetting,
    },
    sources::TrackerBatch,
    store::{CommitPlan, WriteAuthority, WriteAuthority::*},
};

use super::{remove, snapshot};

fn check(plan: &CommitPlan, allowed: &[WriteAuthority], lookup: Option<CreateAttempt>) {
    for entry in [
        Acceptance,
        Delivery,
        Inventory,
        ControlReply,
        SelectionPreparation,
        Checkpoint,
        Sharing,
        Restart,
        Retirement,
        Playback,
        DirectRecheck,
        Replacement,
        BackupActivation,
        RestoreSurvey,
        Release,
    ] {
        assert_eq!(
            plan.write().authorized_by(entry),
            allowed.contains(&entry),
            "{entry:?} for {:?}",
            plan.write()
        );
    }
    assert_eq!(plan.inventory_attempt(), lookup);
}

fn writer(task: &Task) -> Binding {
    Binding {
        attempt: CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("first"),
        },
        id: BindingId::new(9).expect("binding"),
    }
}

#[test]
fn every_intent_change_requires_scoped_acceptance() -> Result<(), DomainError> {
    let task = snapshot(1);
    let owner = task.execution();
    let create = CommitPlan::create(
        Create {
            request: RequestId::new(1).expect("request"),
            download: task.download(),
        },
        Assignment {
            task: owner.task,
            execution: owner.id,
            session: owner.session,
        },
    );
    let pause = CommitPlan::pause(
        &task,
        Pause {
            request: RequestId::new(2).expect("request"),
            task: owner.task,
            expected: task.control_version(),
        },
    )?;
    let resume = CommitPlan::resume(
        pause.next(),
        Resume {
            request: RequestId::new(3).expect("request"),
            task: owner.task,
            expected: pause.next().control_version(),
        },
    )?;
    let removal = CommitPlan::remove(&task, remove(&task))?;
    for plan in [create, pause, resume, removal] {
        check(&plan, &[Acceptance], None);
    }
    for setting in [
        TaskSetting::Sharing(Default::default()),
        TaskSetting::Queue(QueueMove::Back),
        TaskSetting::Limits(Default::default()),
        TaskSetting::Trackers(TrackerBatch::of(None)),
    ] {
        let command = ConfigureTask {
            request: RequestId::new(5).expect("request"),
            task: owner.task,
            expected: task.control_version(),
            setting,
        };
        let edit = CommitPlan::configure_task(&task, command)?;
        check(&edit, &[Acceptance], None);
    }
    Ok(())
}

#[test]
fn selection_and_readback_require_distinct_authorities() -> Result<(), DomainError> {
    let task = snapshot(1);
    let binding = writer(&task);
    let bound = task.dispatch(binding.attempt)?.bind(binding)?.0;
    let manifest_id = ManifestId::new(1).expect("manifest");
    let file_id = FileId::new(2).expect("file");
    let layout = [LayoutEntry::Payload { file_id, bytes: 8 }];
    let manifest = FileManifest::new(manifest_id, 8, &layout)?;
    let choice = Selection::new(&manifest, manifest_id, &[file_id])?;
    let command = Select {
        request: RequestId::new(3).expect("request"),
        task: bound.execution().task,
        expected: bound.control_version(),
    };
    let select = CommitPlan::select(&bound, command, &choice)?;
    let readback = choice.confirm(&manifest, choice.selection_version(), &[true])?;
    let confirmed = CommitPlan::selection_confirmed(select.next(), binding, &readback)?
        .expect("first confirmation");
    let selected = confirmed.next();
    let preference = CommitPlan::configure_task(
        selected,
        ConfigureTask {
            request: RequestId::new(4).expect("setting"),
            task: selected.execution().task,
            expected: selected.control_version(),
            setting: TaskSetting::Files {
                execution: selected.execution().id,
                selection: choice.key(),
                first: ito_ports::files::FilePreference::new(choice.files(), &[file_id])
                    .expect("preferred"),
            },
        },
    )?;
    check(&preference, &[Acceptance], None);
    assert_eq!(preference.next().selection(), selected.selection());
    assert_eq!(preference.next().binding_action(binding), None);
    let rejection = |reason| {
        CommitPlan::selection_rejected(select.next(), binding, choice.key(), reason)
            .expect("matching writer")
            .expect("pending")
    };
    let refused = rejection(ito_ports::store::SelectionRejection::NotApplied);
    let unpinned = rejection(ito_ports::store::SelectionRejection::PinFailed);
    for (plan, authority) in [
        (select, Acceptance),
        (confirmed, ControlReply),
        (refused, ControlReply),
        (unpinned, SelectionPreparation),
    ] {
        check(&plan, &[authority], None);
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);
        assert_eq!(plan.next().writers(), bound.writers());
    }
    Ok(())
}

#[test]
fn a_lookup_can_prove_absence_but_cannot_start_a_call() -> Result<(), DomainError> {
    let task = snapshot(1);
    let binding = writer(&task);
    let attempt = binding.attempt;
    let sent = CommitPlan::dispatch(&task, attempt)?;
    let lost = CommitPlan::uncertain(sent.next(), attempt)?;
    check(&sent, &[Delivery], None);
    check(&lost, &[Delivery], None);
    let bound = CommitPlan::bind(lost.next(), binding)?;
    let rejection = CreateRejection {
        attempt,
        reason: RejectionCode::new(7).expect("reason"),
    };
    let rejected = CommitPlan::reject(lost.next(), rejection)?;
    let conflict = CommitPlan::compare_create_outcome(
        rejected.next(),
        attempt,
        CreateOutcome::Bound(binding.id),
    )?
    .expect("conflicting writer");
    for plan in [bound, rejected, conflict] {
        check(&plan, &[Delivery, Inventory], Some(attempt));
    }
    for proof in [
        NonExecutionProof::CompleteInventory,
        NonExecutionProof::IdempotencyRecord,
    ] {
        let absence = CommitPlan::not_applied(lost.next(), NonExecution { attempt, proof })?;
        check(&absence, &[Inventory], Some(attempt));
    }
    Ok(())
}

#[test]
fn a_historical_lookup_uses_the_original_attempt() -> Result<(), DomainError> {
    let task = snapshot(1);
    let binding = writer(&task);
    let attempt = binding.attempt;
    let next = CreateAttempt {
        number: Attempt::new(2).expect("second"),
        ..attempt
    };
    let ready = task
        .dispatch(attempt)?
        .mark_uncertain(attempt)?
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        })?;
    let historical =
        CommitPlan::historical_writer(&ready.dispatch(next)?, binding)?.expect("older writer");
    check(&historical, &[Delivery, Inventory], Some(attempt));
    assert!(historical.reconciliation_keys().eq([attempt, next]));
    Ok(())
}

#[test]
fn privileged_operations_have_disjoint_entry_points() -> Result<(), DomainError> {
    let task = snapshot(1);
    let hold = CommitPlan::restore_hold(&task)?.expect("first hold");
    check(&hold, &[BackupActivation], None);
    let verified = CommitPlan::restore_verified(hold.next(), &[])?;
    check(&verified, &[RestoreSurvey], None);
    let removed = CommitPlan::remove(&task, remove(&task))?;
    check(&CommitPlan::release(removed.next())?, &[Release], None);

    let binding = writer(&task);
    let bound = CommitPlan::bind(&task.dispatch(binding.attempt)?, binding)?;
    let paused = CommitPlan::observed_pause(bound.next(), binding, true)?;
    check(&paused, &[ControlReply], None);
    let resumed = CommitPlan::observed_pause(paused.next(), binding, false)?;
    check(&resumed, &[ControlReply], None);
    Ok(())
}

#[test]
fn the_incoming_observation_determines_authority_even_after_a_conflict() -> Result<(), DomainError>
{
    let task = snapshot(1);
    let first = writer(&task);
    let key = first.attempt;
    let bound = task.dispatch(key)?.bind(first)?.0;
    let absent = CreateOutcome::NotApplied(NonExecutionProof::CompleteInventory);
    let conflict = CommitPlan::compare_create_outcome(&bound, key, absent)?.expect("conflict");
    check(&conflict, &[Inventory], Some(key));

    // The first pair remains bound vs absent. A newly discovered writer
    // can still arrive directly and must retain its own stop obligation.
    let second = BindingId::new(11).expect("additional lifetime");
    let removed = CommitPlan::remove(conflict.next(), remove(conflict.next()))?;
    let additional =
        CommitPlan::compare_create_outcome(removed.next(), key, CreateOutcome::Bound(second))?
            .expect("additional writer");
    check(&additional, &[Delivery, Inventory], Some(key));
    assert_eq!(additional.next().creation(), conflict.next().creation());
    assert!(additional.stop_targets().eq([first.id, second]));
    Ok(())
}
