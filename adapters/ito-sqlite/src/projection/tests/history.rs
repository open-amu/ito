//! A historical writer can freeze delivery only if the original create was dispatched and retired.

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

fn reject_history(db: &Connection, current: &Task, old: Binding) -> StoreError {
    let plan = CommitPlan::historical_writer(current, old)
        .expect("older number")
        .expect("verify history");
    let tx = db.unchecked_transaction().expect("write");
    let sequence = number(plan.next().revision().get()).expect("sequence");
    let error = apply_plan(&tx, &plan, sequence).expect_err("unverified history");
    tx.rollback().expect("reject");
    assert_eq!(
        task(db, current.execution().task).expect("read").as_ref(),
        Some(current)
    );
    error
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
    assert!(matches!(
        reject_history(&db, &sent, old),
        StoreError::UnmatchedEvidence
    ));
    old.attempt.execution.session.epoch = InstanceEpoch::new(42).expect("stale");
    assert_eq!(
        CommitPlan::historical_writer(&sent, old),
        Err(TransitionError::StaleExecution)
    );
}

#[test]
fn a_stop_attempt_cannot_corroborate_a_create_observation() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 3);
    let writer = Binding {
        attempt,
        id: BindingId::new(9).expect("writer"),
    };
    let bound = persist(&db, CommitPlan::bind(&sent, writer).expect("bind"));
    let gone = persist(&db, removed(&bound));
    db.execute_batch(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch, ordinal)
         SELECT x.execution_id, 2, o.effect_id, x.generation, x.instance_id, x.instance_epoch, 1
         FROM executions x JOIN outbox o USING (execution_id) WHERE o.kind='stop';
         UPDATE outbox SET last_attempt=2, state='dispatching' WHERE kind='stop';",
    )
    .expect("stop delivery");
    let old = Binding {
        attempt: CreateAttempt {
            number: Attempt::new(2).expect("stop"),
            ..attempt
        },
        id: BindingId::new(10).expect("unmatched writer"),
    };
    assert!(matches!(
        reject_history(&db, &gone, old),
        StoreError::UnmatchedEvidence
    ));
}

#[test]
fn a_known_create_without_its_retirement_proof_is_corrupt() {
    for damage in [
        "DELETE FROM evidence WHERE kind='not_applied'",
        "UPDATE attempts SET was_uncertain=0 WHERE attempt=1",
    ] {
        let db = fixture();
        let (first, attempt) = dispatch(&db, &initial(&db), 1);
        let ready = retire(&db, &first, attempt);
        let (second, _) = dispatch(&db, &ready, 3);
        let old = Binding {
            attempt,
            id: BindingId::new(9).expect("writer"),
        };
        assert_eq!(db.execute(damage, []).expect("damage history"), 1);
        assert!(matches!(
            reject_history(&db, &second, old),
            StoreError::Corrupt
        ));
    }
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
    assert_eq!(frozen.writers().historical(), &[writer]);
    let old_lease = take(&db, old);
    let retired = retire(&db, &frozen, current);
    assert!(matches!(
        suspend_inventory(&db, old_lease, 1),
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
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch,
         ordinal, dispatch_revision, dispatch_control_version)
         VALUES (5, 5, 1, 1, 6, 7, 3, ?1, 1)", [retired.revision().get()],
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
    assert_eq!(final_task.writers().historical(), &[other, writer]);
}

#[test]
#[ignore = "Run explicitly before enforcing retirement proof checks during rebuild"]
fn a_historical_conflict_cannot_outlive_its_verified_retirement_proof() {
    let db = fixture();
    let (first, original) = dispatch(&db, &initial(&db), 1);
    let ready = retire(&db, &first, original);
    let (sent, current) = dispatch(&db, &ready, 4);
    let writer = Binding {
        attempt: original,
        id: BindingId::new(11).expect("historical writer"),
    };
    let plan = CommitPlan::historical_writer(&sent, writer)
        .expect("earlier delivery")
        .expect("new writer");
    assert_eq!(
        plan.reconciliation_keys().collect::<Vec<_>>(),
        [original, current]
    );
    let frozen = persist(&db, plan);
    assert!(frozen.is_frozen());
    assert_eq!(frozen.writers().historical(), &[writer]);
    assert_eq!(
        db.execute("UPDATE attempts SET was_uncertain=0 WHERE attempt=1", [])
            .expect("damage retirement"),
        1
    );
    let rebuilt = task(&db, original.execution.task);
    assert!(
        matches!(rebuilt, Err(StoreError::Corrupt)),
        "unexpected retirement: {rebuilt:?}"
    );
    assert_eq!(
        claim(&db, frozen.download().output).expect("ownership"),
        Claim::held_by(&frozen)
    );
}
