//! Stop obligations live in the write, not just the resulting task snapshot.

use super::scenario::{Scenario, observe};
use ito_domain::{
    Binding, BindingId, Creation, Desired, NonExecution, NonExecutionProof, TransitionError,
};
use ito_engine::{plan_remove, reconcile_create};
use ito_ports::{
    delivery::CreateEvidence::{Bound, NotApplied, OutcomeUnknown},
    store::{Claim, CommitPlan},
};

fn writer(binding: Binding, id: u64) -> Binding {
    Binding {
        id: BindingId::new(id).expect("binding lifetime"),
        ..binding
    }
}

fn assert_quarantined_removal(plan: &CommitPlan, expected: &[BindingId]) {
    let task = plan.next();
    assert_eq!(task.desired(), Desired::Removed);
    assert!(matches!(task.creation(), Creation::Quarantined { .. }));
    assert_eq!(task.writers().quarantined(), expected);
    assert_eq!(plan.write().stop_targets(), expected);
    assert_eq!(plan.expected_claim(), Claim::held_by(task));
}

#[test]
fn a_late_binding_always_requires_a_stop_on_removal() {
    let case = Scenario::create();
    let binding = writer(case.binding, 9);
    let attempt = binding.attempt;
    let sent = case.dispatch();
    let lost = observe(sent.next(), OutcomeUnknown(attempt));
    let proof = NotApplied(NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    });

    let removed = plan_remove(case.remove, Some(lost.next())).expect("remove while uncertain");
    let late = observe(removed.next(), Bound(binding));
    assert_eq!(late.write().stop_targets(), &[binding.id]);
    assert_eq!(late.write().reconciliation_key(), None);

    let superseded = observe(removed.next(), proof);
    let conflict = observe(superseded.next(), Bound(binding));
    let ready = observe(lost.next(), proof);
    let quarantined = observe(ready.next(), Bound(binding));
    assert!(quarantined.write().stop_targets().is_empty());
    let after = plan_remove(case.remove, Some(quarantined.next())).expect("remove in quarantine");
    for plan in [&conflict, &after] {
        assert_quarantined_removal(plan, &[binding.id]);
        assert_eq!(plan.write().reconciliation_key(), Some(attempt));
    }
    assert_eq!(conflict.next(), after.next());
}

#[test]
fn conflicting_bindings_require_both_stops_in_either_removal_order() {
    let case = Scenario::create();
    let sent = case.dispatch();
    let a = case.binding;
    let b = writer(a, 9);
    for (first, second) in [(a, b), (b, a)] {
        let bound = observe(sent.next(), Bound(first));
        let removed = plan_remove(case.remove, Some(bound.next())).expect("remove first");
        assert_eq!(removed.write().stop_targets(), &[first.id]);
        let late = observe(removed.next(), Bound(second));

        let conflict = observe(bound.next(), Bound(second));
        assert_eq!(conflict.next().desired(), Desired::Run);
        assert!(conflict.write().stop_targets().is_empty());
        let after = plan_remove(case.remove, Some(conflict.next())).expect("remove both");
        for plan in [&late, &after] {
            assert_quarantined_removal(plan, &[a.id, b.id]);
            assert_eq!(plan.write().reconciliation_key(), Some(a.attempt));
        }
        assert_eq!(late.next(), after.next());
    }
}

#[test]
fn new_quarantined_writers_invalidate_stale_removals_and_replays_do_nothing() {
    let case = Scenario::create();
    let sent = case.dispatch();
    let a = case.binding;
    let b = writer(a, 9);
    let c = writer(a, 8);
    let lost = observe(sent.next(), OutcomeUnknown(a.attempt));
    let absent = observe(
        lost.next(),
        NotApplied(NonExecution {
            attempt: a.attempt,
            proof: NonExecutionProof::IdempotencyRecord,
        }),
    );
    let conflict = observe(absent.next(), Bound(a));
    let early = plan_remove(case.remove, Some(conflict.next())).expect("one known writer");
    let second = observe(conflict.next(), Bound(b));
    assert!(!early.matches(Some(second.next()), early.expected_claim()));
    assert!(second.write().stop_targets().is_empty());
    assert_eq!(second.next().writers().quarantined(), &[a.id, b.id]);
    let after = plan_remove(case.remove, Some(second.next())).expect("recompute removal");
    let late = observe(early.next(), Bound(b));
    assert_eq!(late.next(), after.next());
    assert_quarantined_removal(&after, &[a.id, b.id]);
    assert_quarantined_removal(&late, &[a.id, b.id]);

    let third = observe(after.next(), Bound(c));
    let task = third.next();
    assert_quarantined_removal(&third, &[a.id, c.id, b.id]);
    assert_eq!(third.write().reconciliation_key(), Some(a.attempt));
    assert_eq!(task.creation(), conflict.next().creation());
    assert_eq!(task.control_version(), after.next().control_version());
    assert_eq!(task.revision().get(), after.next().revision().get() + 1);
    assert_eq!(task.dispatch(a.attempt), Err(TransitionError::NotReady));
    for known in [a, b, c] {
        assert_eq!(reconcile_create(task, Bound(known)), Ok(None));
    }
}
