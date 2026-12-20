use super::*;
use crate::fixtures::{REMOVE, binding, dispatched, ready};
use ito_domain::{
    Attempt, BindingAction, BindingId, ExecutionId, Generation, InstanceEpoch, InstanceId, TaskId,
};
use ito_ports::store::Write;

#[test]
fn a_timeout_can_neither_reopen_creation_nor_undo_a_confirmed_binding() {
    let evidence = binding();
    let timeout = CreateEvidence::OutcomeUnknown(evidence.attempt);
    let confirmed = CreateEvidence::Bound(evidence);
    let unknown = reconcile_create(&dispatched(), timeout)
        .expect("same attempt")
        .expect("first timeout");
    assert_eq!(unknown.write(), Write::Reconcile(evidence.attempt));
    assert_eq!(reconcile_create(unknown.next(), timeout), Ok(None));

    let recorded = reconcile_create(unknown.next(), confirmed)
        .expect("correlated")
        .expect("new evidence");
    assert_eq!(
        recorded.write(),
        Write::Bind(BindingAction::Keep(evidence.id))
    );
    assert_eq!(reconcile_create(recorded.next(), timeout), Ok(None));
    assert_eq!(reconcile_create(recorded.next(), confirmed), Ok(None));
    let mut other = evidence;
    other.id = BindingId::new(77).expect("conflicting binding");
    assert_eq!(
        reconcile_create(recorded.next(), CreateEvidence::Bound(other)),
        Err(PlanError::ConflictingBinding)
    );
}

#[test]
fn every_part_of_execution_identity_must_match() {
    let mut evidence = binding();
    let current = dispatched();
    let base = current.execution();
    for execution in [
        ito_domain::Execution {
            task: TaskId::new(42).expect("other task"),
            ..base
        },
        ito_domain::Execution {
            id: ExecutionId::new(10).expect("other execution"),
            ..base
        },
        ito_domain::Execution {
            generation: Generation::new(2).expect("other generation"),
            ..base
        },
        ito_domain::Execution {
            session: ito_domain::Session {
                instance: InstanceId::new(6).expect("other instance"),
                ..base.session
            },
            ..base
        },
        ito_domain::Execution {
            session: ito_domain::Session {
                epoch: InstanceEpoch::new(1).expect("prior session"),
                ..base.session
            },
            ..base
        },
    ] {
        evidence.attempt.execution = execution;
        for event in [
            CreateEvidence::Bound(evidence),
            CreateEvidence::OutcomeUnknown(evidence.attempt),
        ] {
            assert_eq!(
                reconcile_create(&current, event),
                Err(TransitionError::StaleExecution.into())
            );
        }
    }
}

#[test]
fn no_delivery_or_wrong_attempt_cannot_supply_evidence() {
    let mut other = binding();
    other.attempt.number = Attempt::new(2).expect("another attempt");
    let (superseded, _) = ready()
        .remove(REMOVE.task, REMOVE.expected)
        .expect("not sent");
    let (bound, _) = dispatched().bind(binding()).expect("bound");
    for current in [ready(), superseded, dispatched(), bound] {
        for event in [
            CreateEvidence::Bound(other),
            CreateEvidence::OutcomeUnknown(other.attempt),
        ] {
            assert_eq!(
                reconcile_create(&current, event),
                Err(TransitionError::UnexpectedAttempt.into())
            );
        }
    }
}
