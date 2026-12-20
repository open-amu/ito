//! Only correlated evidence can resolve a create, and a timeout cannot erase a binding.

use super::*;
use crate::fixtures::{REMOVE, binding, dispatched, ready};
use ito_domain::{
    Attempt, Binding, BindingAction, BindingId, CreateOutcome, CreateRejection, ExecutionId,
    Generation, InstanceEpoch, InstanceId, NonExecution, NonExecutionProof, RejectionCode, TaskId,
};
use ito_ports::store::Write;

#[test]
fn a_timeout_can_neither_reopen_creation_nor_undo_a_confirmed_binding() {
    let evidence = binding();
    let timeout = CreateEvidence::OutcomeUnknown(evidence.attempt);
    let confirmed = CreateEvidence::Bound(evidence);
    let initial = ready();
    let sent = initial.dispatch(evidence.attempt).expect("eligible");
    let unknown = reconcile_create(&sent, timeout)
        .expect("same attempt")
        .expect("first timeout");
    assert_eq!(unknown.write(), &Write::Reconcile(evidence.attempt));
    assert_eq!(reconcile_create(unknown.next(), timeout), Ok(None));

    let recorded = reconcile_create(unknown.next(), confirmed)
        .expect("correlated")
        .expect("new evidence");
    assert_eq!(
        recorded.write(),
        &Write::Bind(BindingAction::Keep(evidence.id))
    );
    assert_eq!(reconcile_create(recorded.next(), timeout), Ok(None));
    assert_eq!(reconcile_create(recorded.next(), confirmed), Ok(None));

    for (task, revision) in [
        (&initial, 1),
        (&sent, 2),
        (unknown.next(), 3),
        (recorded.next(), 4),
    ] {
        assert_eq!(task.control_version(), initial.control_version());
        assert_eq!(task.revision().get(), revision);
    }

    let mut other = evidence;
    other.id = BindingId::new(77).expect("conflicting binding");
    let quarantine = reconcile_create(recorded.next(), CreateEvidence::Bound(other))
        .expect("same attempt")
        .expect("binding conflict");
    assert!(matches!(quarantine.write(), Write::Quarantine { .. }));
    assert_eq!(quarantine.write().reconciliation_key(), Some(other.attempt));
    assert!(quarantine.write().stop_targets().is_empty());
    assert_eq!(
        quarantine.next().creation(),
        Creation::Quarantined {
            attempt: other.attempt.number,
            recorded: CreateOutcome::Bound(evidence.id),
            observed: CreateOutcome::Bound(other.id),
        }
    );
}

fn outcomes(binding: Binding) -> [CreateEvidence; 4] {
    let attempt = binding.attempt;
    [
        CreateEvidence::Bound(binding),
        CreateEvidence::OutcomeUnknown(attempt),
        CreateEvidence::Rejected(CreateRejection {
            attempt,
            reason: RejectionCode::new(5).expect("reason"),
        }),
        CreateEvidence::NotApplied(NonExecution {
            attempt,
            proof: NonExecutionProof::IdempotencyRecord,
        }),
    ]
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
        for event in outcomes(evidence) {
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
        for event in outcomes(other) {
            assert_eq!(
                reconcile_create(&current, event),
                Err(TransitionError::UnexpectedAttempt.into())
            );
        }
    }
}
