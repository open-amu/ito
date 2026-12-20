//! Only authoritative negative outcomes can close an outstanding create.

use super::scenario::{Scenario, observe};
use ito_domain::{
    Attempt, CreateAttempt, CreateRejection, Creation, Desired, NonExecution, NonExecutionProof,
    RejectionCode, Removal, TransitionError,
};
use ito_engine::{plan_dispatch, plan_remove, reconcile_create};
use ito_ports::{
    delivery::CreateEvidence::{Bound, NotApplied, OutcomeUnknown, Rejected},
    store::{Claim, Write},
};

#[test]
fn rejection_closes_the_action_even_if_the_intent_was_already_removed() {
    let case = Scenario::create();
    let dispatch = case.dispatch();
    let attempt = case.binding.attempt;
    let unknown = observe(dispatch.next(), OutcomeUnknown(attempt));
    let rejection = CreateRejection {
        attempt,
        reason: RejectionCode::new(7).expect("reason"),
    };
    let evidence = Rejected(rejection);
    for current in [dispatch.next(), unknown.next()] {
        let result = observe(current, evidence);
        let rejected = result.next();
        assert_eq!(result.write(), &Write::Reject(rejection));
        assert_eq!(
            rejected.creation(),
            Creation::Rejected(attempt.number, rejection.reason)
        );
        assert_eq!(rejected.control_version(), current.control_version());
        assert_eq!(rejected.revision().get(), current.revision().get() + 1);
        assert_eq!(reconcile_create(rejected, evidence), Ok(None));
        assert_eq!(
            reconcile_create(rejected, OutcomeUnknown(attempt)),
            Ok(None)
        );
        let conflict = observe(rejected, Bound(case.binding));
        assert!(matches!(conflict.write(), Write::Quarantine { .. }));
        assert_eq!(conflict.write().reconciliation_key(), Some(attempt));
        assert!(conflict.write().stop_targets().is_empty());

        let retry = CreateAttempt {
            number: Attempt::new(2).expect("next"),
            ..attempt
        };
        assert_eq!(
            plan_dispatch(rejected, retry, Claim::held_by(rejected)),
            Err(TransitionError::NotReady.into())
        );
        let after = plan_remove(case.remove, Some(rejected)).expect("remove rejected task");
        assert_eq!(
            after.write(),
            &Write::Remove(case.remove.request, Removal::NoPendingCreate)
        );
        let before = plan_remove(case.remove, Some(current)).expect("remove in flight");
        assert_eq!(observe(before.next(), evidence).next(), after.next());
    }
}

#[test]
fn proven_non_execution_retires_the_old_attempt_before_another_dispatch() {
    let case = Scenario::create();
    let claim = Claim::held_by(&case.ready);
    let attempt = CreateAttempt {
        number: Attempt::new(2).expect("delivery"),
        ..case.binding.attempt
    };
    let sent = plan_dispatch(&case.ready, attempt, claim).expect("eligible");
    let evidence = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    assert_eq!(
        reconcile_create(sent.next(), NotApplied(evidence)),
        Err(TransitionError::UnexpectedAttempt.into())
    );
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let retired = observe(lost.next(), NotApplied(evidence));
    let ready = retired.next();
    assert_eq!(retired.write(), &Write::NotApplied(evidence));
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(ready.control_version(), case.ready.control_version());
    assert_eq!(ready.revision().get(), 4);
    assert_eq!(ready.last_attempt(), Some(attempt.number));
    assert_eq!(reconcile_create(ready, NotApplied(evidence)), Ok(None));
    assert!(!sent.matches(Some(ready), claim));
    for stale in [case.binding.attempt, attempt] {
        assert_eq!(
            plan_dispatch(ready, stale, claim),
            Err(TransitionError::UnexpectedAttempt.into())
        );
    }
    let fresh = CreateAttempt {
        number: Attempt::new(3).expect("new delivery"),
        ..attempt
    };
    let retry = plan_dispatch(ready, fresh, claim).expect("new number");
    assert_eq!(
        reconcile_create(retry.next(), NotApplied(evidence)),
        Err(TransitionError::UnexpectedAttempt.into())
    );
    assert_eq!(
        reconcile_create(retry.next(), OutcomeUnknown(attempt)),
        Err(TransitionError::UnexpectedAttempt.into())
    );
}

#[test]
fn removal_and_proven_non_execution_supersede_the_create_in_either_order() {
    let case = Scenario::create();
    let attempt = case.binding.attempt;
    let sent = case.dispatch();
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let evidence = NotApplied(NonExecution {
        attempt,
        proof: NonExecutionProof::IdempotencyRecord,
    });
    let removed = plan_remove(case.remove, Some(lost.next())).expect("remove in flight");
    let late = observe(removed.next(), evidence);
    let retired = observe(lost.next(), evidence);
    let after = plan_remove(case.remove, Some(retired.next())).expect("remove before retry");

    assert_eq!(late.next(), after.next());
    assert_eq!(late.next().creation(), Creation::Superseded);
    assert_eq!(late.next().desired(), Desired::Removed);
    assert_eq!(late.next().control_version().get(), 2);
    assert_eq!(late.next().revision().get(), 5);
    assert_eq!(late.write().reconciliation_key(), None);
    assert_eq!(reconcile_create(late.next(), evidence), Ok(None));
    let conflict = observe(late.next(), Bound(case.binding));
    assert!(matches!(conflict.write(), Write::Quarantine { .. }));
    assert_eq!(conflict.write().reconciliation_key(), Some(attempt));
    assert_eq!(conflict.write().stop_targets(), &[case.binding.id]);
    assert_eq!(
        late.next().dispatch(attempt),
        Err(TransitionError::NotReady)
    );
}
