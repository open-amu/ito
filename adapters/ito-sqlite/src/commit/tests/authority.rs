//! A valid command, driver plan or inventory ticket cannot substitute for
//! the distinct checks required by another transaction entry point.

use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, FileId, FileManifest, LayoutEntry, ManifestId,
    NonExecution, NonExecutionProof, Selection,
};
use ito_ports::{
    acceptance::{Pause, Select},
    delivery::DeliveryStore,
    recovery::RecoveryStore,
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
        store.commit(request, dispatch.clone()),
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
    let receipt = store.commit(request, create).expect("reservation retained");
    assert_eq!(receipt.sequence.get(), 1);
    assert_acceptance(&reader, 1);
    store.persist(history, dispatch, None).expect("dispatch");
    assert_eq!(
        store.receipt(request.scope, receipt.request),
        Ok(Some(receipt))
    );
}

fn selection_plans(bound: &Task, binding: Binding) -> [CommitPlan; 4] {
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
    [select, confirmed, refused, unpinned]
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
    let receipt = store.commit(request, create).expect("accept");
    store
        .persist(history, dispatch.clone(), None)
        .expect("dispatch");
    store.persist(history, lost.clone(), None).expect("unknown");
    let ticket = store
        .claim_inventory(history, attempt)
        .expect("lookup")
        .expect("ticket");

    let pause = CommitPlan::pause(
        current,
        Pause {
            request: RequestId::new(9).expect("new request"),
            task: receipt.task,
            expected: current.control_version(),
        },
    )
    .expect("intent");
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
    let [select, confirmed, refused, unpinned] = selection_plans(bound.next(), binding);
    for plan in [
        pause, hold, verified, observed, select, confirmed, refused, unpinned,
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
