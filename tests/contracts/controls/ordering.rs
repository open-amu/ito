//! Intent changes must neither erase in-flight work nor revalidate stale dispatch plans.

use ito_contracts::writer;
use ito_domain::{
    Attempt, CreateAttempt, Creation, Desired, NonExecution, NonExecutionProof, TransitionError,
};
use ito_engine::{PlanError, plan_dispatch};
use ito_ports::{acceptance::EngineService, delivery::CreateEvidence, store::Claim};
use ito_runtime::ServiceError::Planning;
use ito_sqlite::StoreError;

use super::accepted;

#[test]
fn a_pause_revokes_ready_dispatch_and_resume_requires_a_fresh_plan() {
    let (db, host, client, first) = accepted();
    let ready = host.snapshot(client.scope, first.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let claim = Claim::held_by(&ready);
    let stale = plan_dispatch(&ready, attempt, claim).expect("eligible");
    let pause = client.pause(2, first.task, first.control_version);
    host.service.submit(pause).expect("pause ready");
    let paused = host.snapshot(client.scope, first.task);
    assert_eq!(paused.desired(), Desired::Paused);
    assert!(!paused.writers().all_paused());
    assert_eq!(paused.creation(), Creation::Ready);
    assert_eq!(
        plan_dispatch(&paused, attempt, claim),
        Err(PlanError::Transition(TransitionError::NotReady))
    );
    assert!(matches!(
        host.store.commit_transition(host.history, stale.clone()),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(db.totals().claims, 1);
    assert_eq!(
        host.service.submit(client.create(3, 5, 3)),
        Err(Planning(PlanError::OutputOccupied))
    );
    host.service
        .submit(client.resume(4, first.task, paused.control_version()))
        .expect("resume");
    let resumed = host.snapshot(client.scope, first.task);
    assert!(matches!(
        host.store.commit_transition(host.history, stale),
        Err(StoreError::StalePlan)
    ));
    let (sent, _) = host.dispatch(&resumed, 1);
    assert_eq!(host.snapshot(client.scope, first.task), sent);
    assert_eq!(sent.control_version().get(), 3);
    assert_eq!(sent.revision().get(), 4);
}

#[test]
fn a_proven_absence_during_pause_preserves_the_attempt_until_a_new_authorization() {
    let (db, host, client, first) = accepted();
    let ready = host.snapshot(client.scope, first.task);
    let (sent, attempt) = host.dispatch(&ready, 7);
    let uncertain = host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
    host.service
        .submit(client.pause(2, first.task, uncertain.control_version()))
        .expect("pause");
    let paused = host.snapshot(client.scope, first.task);
    let retired = host.observe(
        &paused,
        CreateEvidence::NotApplied(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    assert_eq!(retired.creation(), Creation::Ready);
    assert_eq!(retired.desired(), Desired::Paused);
    assert_eq!(retired.last_attempt(), Some(attempt.number));
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, first.task), retired);
    host.service
        .submit(client.resume(3, first.task, retired.control_version()))
        .expect("resume");
    let resumed = host.snapshot(client.scope, first.task);
    assert_eq!(
        resumed.dispatch(attempt),
        Err(TransitionError::UnexpectedAttempt)
    );
    let (retry, delivery) = host.dispatch(&resumed, 17);
    let bound = host.observe(&retry, writer(delivery, 8));
    assert_eq!(bound.revision().get(), 8);
    assert_eq!(bound.control_version().get(), 3);
    assert_eq!(host.snapshot(client.scope, first.task), bound);
}

#[test]
fn late_success_obeys_pause_and_removal_after_pruning_control_events() {
    let (db, host, client, first) = accepted();
    let task = first.task;
    let mut current = host.snapshot(client.scope, task);
    for (pause, resume) in [(2, 3), (4, 5)] {
        let paused = host
            .service
            .submit(client.pause(pause, task, current.control_version()))
            .expect("pause");
        host.service
            .submit(client.resume(resume, task, paused.control_version))
            .expect("resume");
        current = host.snapshot(client.scope, task);
    }
    let (sent, attempt) = host.dispatch(&current, 13);
    host.service
        .submit(client.pause(6, task, sent.control_version()))
        .expect("pause in flight");
    let paused = host.snapshot(client.scope, task);
    let bound = host.observe(&paused, writer(attempt, 9));
    assert_eq!(bound.desired(), Desired::Paused);
    assert!(!bound.writers().all_paused());
    assert!(db.stops().is_empty());
    let removed = host
        .service
        .submit(client.remove(7, task, bound.control_version()))
        .expect("remove");
    assert_eq!(removed.control_version.get(), 7);
    assert_eq!(removed.revision.get(), 9);
    host.close();
    rusqlite::Connection::open(db.path())
        .expect("prune connection")
        .execute_batch("DELETE FROM events")
        .expect("prune");
    let host = db.reopen();
    let restored = host.snapshot(client.scope, task);
    assert_eq!(restored.desired(), Desired::Removed);
    assert_eq!(restored.revision(), removed.revision);
    assert_eq!(restored.control_version(), removed.control_version);
    assert_eq!(db.stops(), [9]);
}
