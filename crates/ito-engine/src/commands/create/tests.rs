//! Creation must prove both a fresh task identity and a free claim on the requested output.

use super::*;
use crate::fixtures::{ASSIGNMENT, CREATE, REMOVE, ready};
use ito_domain::OutputId;
use ito_ports::store::Write;

#[test]
fn only_a_fresh_task_and_verified_free_output_can_be_created() {
    let task = ready();
    let (tombstone, _) = task.remove(REMOVE.task, REMOVE.expected).expect("removal");
    let held = Claim::held_by(&task);
    let free = Claim::Free(CREATE.download.output);
    let unrelated = Claim::Free(OutputId::new(20).expect("another output"));

    for (current, claim, rejection) in [
        (Some(&task), free, PlanError::TaskAlreadyExists),
        (Some(&tombstone), free, PlanError::TaskAlreadyExists),
        (None, held, PlanError::OutputOccupied),
        (None, unrelated, PlanError::OwnershipUnverified),
        (None, Claim::Unknown, PlanError::OwnershipUnverified),
    ] {
        assert_eq!(
            plan_create(CREATE, ASSIGNMENT, current, claim),
            Err(rejection)
        );
    }

    let plan = plan_create(CREATE, ASSIGNMENT, None, free).expect("fresh task");
    assert_eq!(plan.write(), &Write::Create(CREATE.request, None));
    assert_eq!(plan.next(), &task);
    assert!(plan.matches(None, free));
    assert!(!plan.matches(Some(&task), free));
    for claim in [held, unrelated, Claim::Unknown] {
        assert!(!plan.matches(None, claim));
    }
}
