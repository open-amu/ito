//! A valid command, driver plan or inventory ticket cannot substitute for
//! the distinct checks required by another transaction entry point.

use ito_domain::{
    Attempt, Binding, BindingId, CheckpointSerial, CreateAttempt, ExecutionId, FileId,
    FileManifest, Generation, LayoutEntry, ManifestId, NonExecution, NonExecutionProof,
    RetirementCompletion, Selection, SharingSample, SharingStats,
};
use ito_ports::{
    acceptance::{Pause, Select},
    checkpoint::{Capture, Checkpoint, CheckpointStore, DriverFormat},
    delivery::DeliveryStore,
    recovery::RecoveryStore,
    sharing::SharingStore,
    store::Write,
};

use super::*;

#[test]
fn crossed_acceptance_delivery_and_release_leave_the_reservation_intact() {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    let reader = open::reader(&path).expect("reader");
    let history = request.scope.history();
    let attempt = CreateAttempt {
        execution: create.next().execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    let dispatch = CommitPlan::dispatch(create.next(), attempt).expect("dispatch");
    assert_eq!(
        store.commit(request.clone(), dispatch.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.persist(history, create.clone(), None),
        Err(StoreFailure::InvalidPlan)
    );
    for plan in [&create, &dispatch] {
        assert_eq!(
            store.release_claim(history, plan.clone()),
            Err(StoreFailure::InvalidPlan)
        );
    }
    assert_acceptance(&reader, 0);
    let receipt = store
        .commit(request.clone(), create)
        .expect("reservation retained");
    assert_eq!(receipt.sequence.get(), 1);
    assert_acceptance(&reader, 1);
    store.persist(history, dispatch, None).expect("dispatch");
    assert_eq!(
        store.receipt(request.scope, receipt.request),
        Ok(Some(receipt))
    );
}

fn selection_plans(bound: &Task, binding: Binding) -> [CommitPlan; 6] {
    let manifest_id = ManifestId::new(11).expect("manifest");
    let file_id = FileId::new(12).expect("file");
    let layout = [LayoutEntry::Payload { file_id, bytes: 8 }];
    let manifest = FileManifest::new(manifest_id, 8, &layout).expect("layout");
    let choice = Selection::new(&manifest, manifest_id, &[file_id]).expect("choice");
    let command = Select {
        request: RequestId::new(13).expect("select"),
        task: bound.execution().task,
        expected: bound.control_version(),
    };
    let select = CommitPlan::select(bound, command, &choice).expect("selection");
    let readback = choice
        .confirm(&manifest, choice.selection_version(), &[true])
        .expect("readback");
    let confirmed = CommitPlan::selection_confirmed(select.next(), binding, &readback)
        .expect("matching writer")
        .expect("first confirmation");
    let rejected = |reason| {
        CommitPlan::selection_rejected(select.next(), binding, choice.key(), reason)
            .expect("matching writer")
            .expect("pending")
    };
    let refused = rejected(ito_ports::store::SelectionRejection::NotApplied);
    let unpinned = rejected(ito_ports::store::SelectionRejection::PinFailed);
    let [checkpoint, restart] = checkpoint_plans(confirmed.next(), binding, choice);
    [select, confirmed, refused, unpinned, checkpoint, restart]
}

fn checkpoint_plans(confirmed: &Task, binding: Binding, choice: Selection) -> [CommitPlan; 2] {
    let paused = confirmed
        .pause(confirmed.execution().task, confirmed.control_version())
        .expect("request pause")
        .observed_pause(binding, true)
        .expect("confirm pause");
    let capture = Capture {
        format: DriverFormat::new("fixture/1").expect("driver format"),
        verified: vec![true],
        downloaded_bytes: 8,
        uploaded_bytes: 0,
        active_ms: 0,
        needs_recheck: false,
    };
    let stats = SharingStats::new(SharingSample {
        binding,
        monotonic_ms: 10,
        downloaded_bytes: capture.downloaded_bytes,
        uploaded_bytes: 0,
    });
    let snapshot = Checkpoint::new(
        CheckpointSerial::new(1).expect("first observation"),
        binding,
        choice,
        capture,
        ito_ports::checkpoint::MeterBaseline::Open(stats),
    )
    .expect("checkpoint");
    let saved = CommitPlan::checkpoint(&paused, snapshot.clone()).expect("capture");
    let mut fresh = binding.attempt;
    fresh.execution.id = ExecutionId::new(14).expect("new execution");
    fresh.execution.generation = Generation::new(2).expect("next generation");
    fresh.execution.session.epoch = InstanceEpoch::new(9).expect("new epoch");
    let restart = CommitPlan::restart(saved.next(), &snapshot, fresh).expect("restart");
    [saved, restart]
}

#[test]
fn a_live_inventory_ticket_cannot_authorize_commands_backup_actions_or_a_control_reply() {
    let (directory, mode, request, create) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock).expect("writer");
    let history = request.scope.history();
    let attempt = CreateAttempt {
        execution: create.next().execution(),
        number: Attempt::new(1).expect("attempt"),
    };
    let dispatch = CommitPlan::dispatch(create.next(), attempt).expect("dispatch");
    let lost = CommitPlan::uncertain(dispatch.next(), attempt).expect("unknown");
    let current = lost.next();
    let receipt = store.commit(request.clone(), create).expect("accept");
    store
        .persist(history, dispatch.clone(), None)
        .expect("dispatch");
    store.persist(history, lost.clone(), None).expect("unknown");
    let ticket = store
        .claim_inventory(history, attempt)
        .expect("lookup")
        .expect("ticket");

    let pause_command = Pause {
        request: RequestId::new(9).expect("new request"),
        task: receipt.task,
        expected: current.control_version(),
    };
    let pause = CommitPlan::pause(current, pause_command).expect("intent");
    let hold = CommitPlan::restore_hold(current)
        .expect("restore")
        .expect("hold");
    let verified = CommitPlan::restore_verified(hold.next(), &[]).expect("verified");
    let binding = Binding {
        attempt,
        id: BindingId::new(10).expect("writer"),
    };
    let bound = CommitPlan::bind(current, binding).expect("binding");
    let observed = CommitPlan::observed_pause(bound.next(), binding, true).expect("observed");
    let [select, confirmed, refused, unpinned, checkpoint, restart] =
        selection_plans(bound.next(), binding);
    let retirement = |carry| {
        CommitPlan::retire(checkpoint.next(), restart.next().execution(), carry).expect("retire")
    };
    let retire = retirement(RetirementCompletion::Preserve);
    let discard = retirement(RetirementCompletion::Discard);
    assert_eq!(
        retire.next().completion(),
        Some(ito_domain::Completion::AllVerified)
    );
    assert_eq!(discard.next().completion(), None);
    let check = CommitPlan::recheck(
        retire.next(),
        ito_ports::acceptance::Recheck {
            task: retire.next().execution().task,
            request: RequestId::new(72).expect("request"),
            expected: retire.next().control_version(),
        },
    )
    .expect("recheck");
    let checked = CommitPlan::finish_recheck(check.next()).expect("direct");
    let upload = CommitPlan::configure_task(
        current,
        ito_ports::acceptance::ConfigureTask {
            request: RequestId::new(73).expect("request"),
            task: receipt.task,
            expected: current.control_version(),
            setting: ito_ports::acceptance::TaskSetting::Sharing(
                ito_ports::sharing::SharingIntent::new(&ito_domain::SharingPolicy::DuringDownload(
                    ito_domain::SharingGoal::CONTINUOUS,
                )),
            ),
        },
    )
    .expect("upload intent");
    let changed = CommitPlan::replace_missing(check.next()).expect("drained");
    let damage = CommitPlan::invalidate_completion(retire.next(), 0).expect("complete default");
    let Write::Checkpoint(sample) = checkpoint.write() else {
        panic!("checkpoint fixture")
    };
    let policy = ito_domain::SharingPolicy::Always(ito_domain::SharingGoal::CONTINUOUS);
    let configure =
        CommitPlan::configure_sharing(confirmed.next(), sample.as_ref().clone(), policy.clone())
            .expect("host policy");
    let grant =
        CommitPlan::authorize_sharing(history, confirmed.next(), sample.as_ref().clone(), policy)
            .expect("upload setting");
    let fresh_request = Request {
        command: Command::Pause(pause_command),
        ..request
    };
    for (plan, allowed, forbidden) in [
        (&upload, WriteAuthority::Acceptance, WriteAuthority::Sharing),
        (
            &check,
            WriteAuthority::Acceptance,
            WriteAuthority::DirectRecheck,
        ),
        (
            &checked,
            WriteAuthority::DirectRecheck,
            WriteAuthority::Playback,
        ),
        (
            &changed,
            WriteAuthority::Replacement,
            WriteAuthority::DirectRecheck,
        ),
        (
            &configure,
            WriteAuthority::Sharing,
            WriteAuthority::ControlReply,
        ),
        (&grant, WriteAuthority::Sharing, WriteAuthority::Checkpoint),
        (&retire, WriteAuthority::Retirement, WriteAuthority::Restart),
        (
            &damage,
            WriteAuthority::Playback,
            WriteAuthority::Checkpoint,
        ),
        (
            &discard,
            WriteAuthority::Retirement,
            WriteAuthority::Checkpoint,
        ),
        (
            &checkpoint,
            WriteAuthority::Checkpoint,
            WriteAuthority::Restart,
        ),
        (
            &restart,
            WriteAuthority::Restart,
            WriteAuthority::Checkpoint,
        ),
    ] {
        assert!(CheckedWrite::new(plan, allowed).is_ok());
        assert!(matches!(
            CheckedWrite::new(plan, forbidden),
            Err(StoreError::InvalidPlan)
        ));
        assert_eq!(
            store.commit(fresh_request.clone(), plan.clone()),
            Err(StoreFailure::InvalidPlan)
        );
    }
    for wrong in [
        &upload,
        &checkpoint,
        &dispatch,
        &confirmed,
        &retire,
        &discard,
        &damage,
        &restart,
    ] {
        assert_eq!(
            store.save_sharing(history, wrong.clone()),
            Err(StoreFailure::InvalidPlan)
        );
    }
    for wrong in [
        &dispatch, &confirmed, &retire, &discard, &damage, &restart, &configure, &grant, &upload,
    ] {
        assert_eq!(
            store.save_checkpoint(history, wrong.clone()),
            Err(StoreFailure::InvalidPlan)
        );
    }
    for plan in [
        pause, hold, verified, observed, select, confirmed, refused, unpinned, checkpoint, restart,
        retire, discard, damage, configure, grant, upload,
    ] {
        assert_eq!(
            store.persist(history, plan.clone(), Some(ticket)),
            Err(StoreFailure::InvalidPlan)
        );
        assert!(matches!(
            store.commit_transition(history, plan.clone()),
            Err(StoreError::InvalidPlan)
        ));
        assert_eq!(
            store.release_claim(history, plan),
            Err(StoreFailure::InvalidPlan)
        );
    }
    for plan in [&dispatch, &lost] {
        assert_eq!(
            store.persist(history, plan.clone(), Some(ticket)),
            Err(StoreFailure::InvalidPlan)
        );
    }
    assert_eq!(
        store.task(request.scope, receipt.task),
        Ok(Some(current.clone()))
    );
    let reader = open::reader(&path).expect("independent reader");
    assert!(
        reader
            .prepare(
                "SELECT 1 FROM event_cursor WHERE high_water=3
                 AND NOT EXISTS (SELECT 1 FROM selections)
                 AND NOT EXISTS (SELECT 1 FROM checkpoints)
                 AND NOT EXISTS (SELECT 1 FROM completion_invalidations)
                 AND NOT EXISTS (SELECT 1 FROM sharing_settings)
                 AND NOT EXISTS (SELECT 1 FROM sharing_intents)
                 AND NOT EXISTS (SELECT 1 FROM restarts)
                 AND NOT EXISTS (SELECT 1 FROM operations WHERE kind='select')",
            )
            .expect("selection side effects")
            .exists([])
            .expect("read committed history")
    );
    let proof = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absence = CommitPlan::not_applied(current, proof).expect("proof");
    store
        .persist(history, absence.clone(), Some(ticket))
        .expect("ticket retained");
    assert_eq!(
        store.task(request.scope, receipt.task),
        Ok(Some(absence.next().clone()))
    );
    assert_eq!(store.relinquish(ticket), Err(StoreFailure::StalePlan));
}
