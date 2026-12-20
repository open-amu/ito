//! A second account of one delivery can corroborate or contradict its first result.

use super::scenario::{Scenario, observe};
use ito_domain::{
    Attempt, CreateAttempt, CreateOutcome, CreateRejection, Creation, Desired, NonExecution,
    NonExecutionProof, RejectionCode, Removal, TransitionError,
};
use ito_engine::{plan_dispatch, plan_remove, reconcile_create};
use ito_ports::{
    delivery::CreateEvidence::{Bound, NotApplied, OutcomeUnknown, Rejected},
    store::{Claim, CommitPlan, Write},
};

fn refusal(attempt: CreateAttempt) -> CreateRejection {
    CreateRejection {
        attempt,
        reason: RejectionCode::new(9).expect("rejection code"),
    }
}

fn absence(attempt: CreateAttempt) -> NonExecution {
    NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    }
}

#[test]
fn a_completed_inventory_does_not_reopen_a_rejected_action() {
    let case = Scenario::create();
    let attempt = case.binding.attempt;
    let sent = case.dispatch();
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let rejected = observe(lost.next(), Rejected(refusal(attempt)));
    assert_eq!(
        reconcile_create(rejected.next(), NotApplied(absence(attempt))),
        Ok(None)
    );
}

#[test]
fn a_late_refusal_preserves_the_result_of_non_execution() {
    let case = Scenario::create();
    let attempt = case.binding.attempt;
    let sent = case.dispatch();
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let ready = observe(lost.next(), NotApplied(absence(attempt)));
    let removed = plan_remove(case.remove, Some(ready.next())).expect("supersede");
    assert_eq!(ready.next().creation(), Creation::Ready);
    assert_eq!(removed.next().creation(), Creation::Superseded);
    for task in [ready.next(), removed.next()] {
        assert_eq!(reconcile_create(task, Rejected(refusal(attempt))), Ok(None));
    }
}

#[test]
fn a_late_writer_invalidates_retry_plans_and_blocks_fresh_dispatch() {
    let case = Scenario::create();
    let attempt = case.binding.attempt;
    let sent = case.dispatch();
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let retired = observe(lost.next(), NotApplied(absence(attempt)));
    let ready = retired.next();
    let claim = Claim::held_by(ready);
    let second = CreateAttempt {
        number: Attempt::new(2).expect("new delivery"),
        ..attempt
    };
    let retry = plan_dispatch(ready, second, claim).expect("eligible before conflict");
    let removal = plan_remove(case.remove, Some(ready)).expect("remove before conflict");
    let quarantine = observe(ready, Bound(case.binding));
    let blocked = quarantine.next();

    assert!(matches!(quarantine.write(), Write::Quarantine { .. }));
    assert!(quarantine.write().stop_targets().is_empty());
    assert_eq!(quarantine.write().reconciliation_key(), Some(attempt));
    assert_eq!(
        blocked.creation(),
        Creation::Quarantined {
            attempt: attempt.number,
            recorded: CreateOutcome::NotApplied(absence(attempt).proof),
            observed: CreateOutcome::Bound(case.binding.id),
        }
    );
    assert_eq!(blocked.desired(), Desired::Run);
    assert_eq!(blocked.control_version(), ready.control_version());
    assert_eq!(blocked.revision().get(), ready.revision().get() + 1);
    assert!(!retry.matches(Some(blocked), claim));
    assert!(!removal.matches(Some(blocked), claim));
    assert!(!quarantine.matches(Some(retry.next()), claim));
    assert!(!quarantine.matches(Some(ready), Claim::Unknown));
    assert_eq!(
        plan_dispatch(blocked, second, claim),
        Err(TransitionError::NotReady.into())
    );
    assert_eq!(
        CommitPlan::dispatch(blocked, second),
        Err(TransitionError::NotReady)
    );
    for event in [
        Bound(case.binding),
        NotApplied(absence(attempt)),
        OutcomeUnknown(attempt),
    ] {
        assert_eq!(reconcile_create(blocked, event), Ok(None));
    }
    assert_eq!(
        reconcile_create(blocked, Rejected(refusal(second))),
        Err(TransitionError::UnexpectedAttempt.into())
    );
}

#[test]
fn a_negative_result_cannot_erase_a_binding_and_removal_preserves_quarantine() {
    let case = Scenario::create();
    let attempt = case.binding.attempt;
    let sent = case.dispatch();
    let bound = observe(sent.next(), Bound(case.binding));
    let removed = plan_remove(case.remove, Some(bound.next())).expect("remove bound task");
    assert_eq!(removed.write().stop_targets(), &[case.binding.id]);

    for (event, observed) in [
        (
            Rejected(refusal(attempt)),
            CreateOutcome::Rejected(refusal(attempt).reason),
        ),
        (
            NotApplied(absence(attempt)),
            CreateOutcome::NotApplied(absence(attempt).proof),
        ),
    ] {
        let quarantine = observe(bound.next(), event);
        assert!(quarantine.write().stop_targets().is_empty());
        let after =
            plan_remove(case.remove, Some(quarantine.next())).expect("remove quarantined task");
        assert!(matches!(
            after.write(),
            &Write::Remove(request, Removal::Quarantine(_)) if request == case.remove.request
        ));
        assert_eq!(after.next().desired(), Desired::Removed);
        assert_eq!(
            after.next().creation(),
            Creation::Quarantined {
                attempt: attempt.number,
                recorded: CreateOutcome::Bound(case.binding.id),
                observed,
            }
        );
        let late = observe(removed.next(), event);
        assert!(matches!(late.write(), Write::Quarantine { .. }));
        for plan in [&late, &after] {
            assert_eq!(plan.write().reconciliation_key(), Some(attempt));
            assert_eq!(plan.write().stop_targets(), &[case.binding.id]);
        }
        assert_eq!(late.next(), after.next());
    }
}
