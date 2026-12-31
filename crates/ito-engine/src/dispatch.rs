//! Only the verified owner may propose delivery of an eligible create.

use ito_domain::{CreateAttempt, Task};
use ito_ports::store::{Claim, CommitPlan};

use crate::PlanError;

/// Plan authorization for a queued create. A worker must commit this plan before
/// sending anything and must not retry the delivery on an ambiguous outcome.
pub fn plan_dispatch(
    current: &Task,
    attempt: CreateAttempt,
    claim: Claim,
    displaced: Option<ito_domain::ManifestId>,
) -> Result<CommitPlan, PlanError> {
    if claim != Claim::held_by(current) {
        return Err(PlanError::OwnershipUnverified);
    }
    Ok(match displaced {
        Some(manifest) => CommitPlan::dispatch_returned(current, attempt, manifest)?,
        None => CommitPlan::dispatch(current, attempt)?,
    })
}

#[cfg(test)]
mod tests;
