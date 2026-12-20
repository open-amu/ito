//! Bind a new request to an unused identity and the exact output being reserved.

use ito_domain::Task;
use ito_ports::{
    acceptance::{Assignment, Create},
    store::{Claim, CommitPlan},
};

use crate::PlanError;

/// Propose one creation after request deduplication and backend selection.
///
/// The snapshot must cover the assigned task ID and the requested output.
/// Previously removed task IDs are never recycled.
pub fn plan_create(
    command: Create,
    assignment: Assignment,
    current: Option<&Task>,
    claim: Claim,
) -> Result<CommitPlan, PlanError> {
    if current.is_some() {
        return Err(PlanError::TaskAlreadyExists);
    }
    let output = command.download.output;
    match claim {
        Claim::Free(key) if key == output => Ok(CommitPlan::create(command, assignment)),
        Claim::Held { output: key, .. } if key == output => Err(PlanError::OutputOccupied),
        Claim::Free(_) | Claim::Held { .. } | Claim::Unknown => Err(PlanError::OwnershipUnverified),
    }
}

#[cfg(test)]
mod tests;
