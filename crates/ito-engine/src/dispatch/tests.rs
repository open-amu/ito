//! A queued create cannot authorize dispatch after its execution or output owner changes.

use super::*;
use crate::fixtures::{binding, ready};
use ito_domain::{DomainError, ExecutionId, OutputId};

#[test]
fn both_the_queue_entry_and_the_claim_must_match_the_task() {
    let task = ready();
    let attempt = binding().attempt;
    let output = task.download().output;
    let mut stale = attempt;
    stale.execution.id = ExecutionId::new(20).expect("another execution");

    for claim in [
        Claim::Unknown,
        Claim::Free(output),
        Claim::Held {
            output,
            owner: stale.execution,
        },
        Claim::Held {
            output: OutputId::new(21).expect("another output"),
            owner: attempt.execution,
        },
    ] {
        assert_eq!(
            plan_dispatch(&task, attempt, claim, None),
            Err(PlanError::OwnershipUnverified)
        );
    }
    assert_eq!(
        plan_dispatch(&task, stale, Claim::held_by(&task), None),
        Err(DomainError::StaleExecution.into())
    );
}
