use super::*;
use ito_domain::TransitionError;

fn retire(db: &Connection, sent: &Task, attempt: CreateAttempt) -> Task {
    let uncertain = persist(db, CommitPlan::uncertain(sent, attempt).expect("unknown"));
    let proof = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    persist(
        db,
        CommitPlan::not_applied(&uncertain, proof).expect("verified absence"),
    )
}

#[test]
fn only_an_actual_retired_delivery_can_freeze_a_newer_creation() {
    let db = fixture();
    let (sent, current) = dispatch(&db, &initial(&db), 3);
    let mut old = Binding {
        attempt: current,
        id: BindingId::new(9).expect("writer"),
    };
    assert_eq!(
        CommitPlan::historical_writer(&sent, old),
        Err(TransitionError::UnexpectedAttempt)
    );
    old.attempt.number = Attempt::new(1).expect("gap");
    let plan = CommitPlan::historical_writer(&sent, old)
        .expect("older number")
        .expect("verify history");
    let tx = db.unchecked_transaction().expect("write");
    assert!(matches!(apply(&tx, &plan, 3), Err(StoreError::InvalidPlan)));
    tx.rollback().expect("reject");
    assert_eq!(
        task(&db, sent.execution().task).expect("read"),
        Some(sent.clone())
    );
    old.attempt.execution.session.epoch = InstanceEpoch::new(42).expect("stale");
    assert_eq!(
        CommitPlan::historical_writer(&sent, old),
        Err(TransitionError::StaleExecution)
    );
}

#[test]
fn a_retired_writer_blocks_further_dispatch_even_after_the_latest_retry_is_retired() {
    let db = fixture();
    let (first, old) = dispatch(&db, &initial(&db), 1);
    let ready = retire(&db, &first, old);
    let (sent, current) = dispatch(&db, &ready, 4);
    let writer = Binding {
        attempt: old,
        id: BindingId::new(11).expect("old writer"),
    };
    let plan = CommitPlan::historical_writer(&sent, writer)
        .expect("historical")
        .expect("new");
    assert_eq!(
        plan.reconciliation_keys().collect::<Vec<_>>(),
        [old, current]
    );
    let frozen = persist(&db, plan);
    assert_eq!(frozen.creation(), sent.creation());
    assert_eq!(frozen.historical_writers(), &[writer]);
    let old_lease = take(&db, old);
    let retired = retire(&db, &frozen, current);
    assert!(matches!(
        suspend_inventory(&db, old_lease),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(take(&db, old).revision(), retired.revision().get());
    assert_eq!(CommitPlan::historical_writer(&retired, writer), Ok(None));
    let fresh = CreateAttempt {
        number: Attempt::new(5).expect("new attempt"),
        ..old
    };
    assert_eq!(
        CommitPlan::dispatch(&retired, fresh),
        Err(TransitionError::NotReady)
    );
    assert!(db.execute(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch, ordinal, dispatch_revision)
         VALUES (5, 5, 1, 1, 6, 7, 3, ?1)", [retired.revision().get()],
    ).is_err());
    let remove = removed(&retired);
    assert_eq!(remove.stop_targets().collect::<Vec<_>>(), [writer.id]);
    let gone = persist(&db, remove);
    let other = Binding {
        id: BindingId::new(8).expect("additional"),
        ..writer
    };
    let extra = CommitPlan::historical_writer(&gone, other)
        .expect("historical")
        .expect("new");
    assert_eq!(extra.stop_targets().collect::<Vec<_>>(), [other.id]);
    let final_task = persist(&db, extra);
    assert_eq!(final_task.historical_writers(), &[other, writer]);
}
