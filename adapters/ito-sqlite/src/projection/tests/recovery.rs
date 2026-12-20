//! Rebuilding a task must preserve retirement proofs and the status of outstanding inventory.

use super::*;

#[test]
fn rebuilding_a_retired_attempt_preserves_the_proof_and_retry_number() {
    let db = fixture();
    let mut ready = initial(&db);
    for (number, proof) in [
        (2, NonExecutionProof::CompleteInventory),
        (8, NonExecutionProof::IdempotencyRecord),
    ] {
        let (sent, attempt) = dispatch(&db, &ready, number);
        let uncertain = persist(&db, CommitPlan::uncertain(&sent, attempt).expect("unknown"));
        ready = persist(
            &db,
            CommitPlan::not_applied(&uncertain, NonExecution { attempt, proof }).expect("empty"),
        );
        assert!(claim_inventory(&db, attempt, 1).expect("retired").is_none());
    }
    let superseded = persist(&db, removed(&ready));
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: ready.last_attempt().expect("last"),
    };
    let isolated = persist(&db, conflict(&superseded, attempt, 9));
    assert_eq!(take(&db, attempt).revision(), isolated.revision().get());
}

#[test]
fn a_quarantine_after_rejection_preserves_a_suspended_check_across_removal() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    let rejected = persist(
        &db,
        CommitPlan::reject(
            &sent,
            CreateRejection {
                attempt,
                reason: RejectionCode::new(9).expect("reason"),
            },
        )
        .expect("rejected"),
    );
    let isolated = persist(&db, conflict(&rejected, attempt, 8));
    let ticket = take(&db, attempt);
    suspend_inventory(&db, ticket, 1).expect("archive");
    let removed = persist(&db, removed(&isolated));
    assert!(
        claim_inventory(&db, attempt, 1)
            .expect("suspended")
            .is_none()
    );
    resume_inventory(&db, attempt).expect("recheck");
    let fresh = take(&db, attempt);
    assert_eq!(fresh.revision(), removed.revision().get());
    assert!(matches!(
        suspend_inventory(&db, ticket, 1),
        Err(StoreError::StalePlan)
    ));
    recover_inventory(&db).expect("reopen");
    let reclaimed = take(&db, attempt);
    assert_ne!(fresh.serial(), reclaimed.serial());
    assert!(matches!(
        suspend_inventory(&db, fresh, 1),
        Err(StoreError::StalePlan)
    ));
    suspend_inventory(&db, reclaimed, 1).expect("archive again");
}
