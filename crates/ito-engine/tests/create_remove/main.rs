//! Public engine behavior for competing plans. A winning plan replaces the
//! snapshot. Every loser must be discarded and recomputed against the winner.

mod scenario;

use ito_domain::{BindingAction, Creation, Desired, Removal, TransitionError};
use ito_engine::{plan_dispatch, plan_remove, reconcile_create};
use ito_ports::{
    driver::CreateEvidence,
    store::{Claim, Write},
};
use scenario::{Scenario, observe};

#[test]
fn removal_wins_and_invalidates_the_queued_create() {
    let case = Scenario::create();
    let claim = Claim::held_by(&case.ready);
    let dispatch = case.dispatch();
    let removal = plan_remove(case.remove, Some(&case.ready)).expect("remove before dispatch");
    assert!(removal.matches(Some(&case.ready), claim));
    assert_eq!(
        removal.write(),
        Write::Remove(case.remove.request, Removal::SupersedeCreate)
    );

    let removed = removal.next();
    assert_eq!(removed.desired(), Desired::Removed);
    assert_eq!(removed.creation(), Creation::Superseded);
    assert!(!dispatch.matches(Some(removed), claim));
    assert_eq!(
        plan_dispatch(removed, case.binding.attempt, claim),
        Err(TransitionError::NotReady.into())
    );
    assert_eq!(
        reconcile_create(removed, CreateEvidence::Bound(case.binding)),
        Err(TransitionError::UnexpectedAttempt.into())
    );
}

#[test]
fn dispatch_wins_even_though_neither_version_changed() {
    let case = Scenario::create();
    let stale = plan_remove(case.remove, Some(&case.ready)).expect("not yet dispatched");
    let dispatch = case.dispatch();
    let sent = dispatch.next();
    let claim = Claim::held_by(sent);
    assert_eq!(sent.control_version(), case.ready.control_version());
    assert_eq!(sent.revision(), case.ready.revision());
    assert!(!stale.matches(Some(sent), claim));

    let remove = plan_remove(case.remove, Some(sent)).expect("remove in flight");
    assert!(remove.matches(Some(sent), claim));
    assert!(!remove.matches(Some(sent), Claim::Unknown));
    assert_eq!(
        remove.write(),
        Write::Remove(
            case.remove.request,
            Removal::Reconcile(case.binding.attempt)
        )
    );

    let evidence = CreateEvidence::Bound(case.binding);
    let bind = observe(sent, evidence);
    assert_eq!(
        bind.write(),
        Write::Bind(BindingAction::Keep(case.binding.id))
    );
    assert!(!remove.matches(Some(bind.next()), claim));
    assert!(!bind.matches(Some(remove.next()), claim));

    let late = observe(remove.next(), evidence);
    assert_eq!(
        late.write(),
        Write::Bind(BindingAction::Stop(case.binding.id))
    );
    let final_task = late.next();
    assert_eq!(final_task.desired(), Desired::Removed);
    assert_eq!(final_task.control_version().get(), 2);
    assert_eq!(final_task.revision().get(), 3);
    assert_eq!(reconcile_create(final_task, evidence), Ok(None));

    let after_bind = plan_remove(case.remove, Some(bind.next())).expect("remove known binding");
    assert_eq!(
        after_bind.write(),
        Write::Remove(case.remove.request, Removal::Stop(case.binding.id))
    );
    assert_eq!(after_bind.next(), final_task);
}

#[test]
fn timeout_and_removal_share_one_lookup_regardless_of_order() {
    let case = Scenario::create();
    let dispatch = case.dispatch();
    let sent = dispatch.next();
    let attempt = case.binding.attempt;
    let timeout = CreateEvidence::OutcomeUnknown(attempt);

    let remove = plan_remove(case.remove, Some(sent)).expect("remove while sending");
    let lost_after = observe(remove.next(), timeout);
    let lost = observe(sent, timeout);
    let remove_after = plan_remove(case.remove, Some(lost.next())).expect("remove after loss");

    for plan in [&remove, &lost_after, &lost, &remove_after] {
        assert_eq!(plan.write().reconciliation_key(), Some(attempt));
        assert_eq!(plan.expected_claim(), Claim::held_by(sent));
    }
    assert_eq!(lost_after.next(), remove_after.next());
    assert_eq!(reconcile_create(lost_after.next(), timeout), Ok(None));
    let late = observe(lost_after.next(), CreateEvidence::Bound(case.binding));
    assert_eq!(
        late.write(),
        Write::Bind(BindingAction::Stop(case.binding.id))
    );
    assert_eq!(late.write().reconciliation_key(), None);
}
