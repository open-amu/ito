use ito_domain::{Creation, Task, TransitionError};
use ito_ports::{driver::CreateEvidence, store::CommitPlan};

use crate::PlanError;

/// Reconcile a live response or an inventory result against the latest intent.
///
/// `Ok(None)` means no new fact (duplicate, or timeout after confirmation).
/// Mismatches must be retained separately for investigation. Quarantine
/// conflicting outcomes before allowing another dispatch, even for a ready
/// task. An error cannot advance the projection or release the reservation.
pub fn reconcile_create(
    current: &Task,
    evidence: CreateEvidence,
) -> Result<Option<CommitPlan>, PlanError> {
    use CreateEvidence::{Bound, NotApplied, OutcomeUnknown, Rejected};

    let attempt = evidence.attempt();
    current.check_execution(attempt.execution)?;
    if current.last_attempt() != Some(attempt.number) {
        return Err(TransitionError::UnexpectedAttempt.into());
    }

    let plan = match (current.creation(), evidence) {
        (Creation::Dispatching(_), OutcomeUnknown(_)) => CommitPlan::uncertain(current, attempt)?,
        (_, OutcomeUnknown(_)) => return Ok(None),

        (Creation::Dispatching(_) | Creation::Uncertain(_), Bound(binding)) => {
            CommitPlan::bind(current, binding)?
        }
        (Creation::Dispatching(_) | Creation::Uncertain(_), Rejected(rejection)) => {
            CommitPlan::reject(current, rejection)?
        }
        (Creation::Uncertain(_), NotApplied(proof)) => CommitPlan::not_applied(current, proof)?,
        (Creation::Dispatching(_), NotApplied(_)) => {
            return Err(TransitionError::UnexpectedAttempt.into());
        }

        (Creation::Bound(_, id), Bound(binding)) if binding.id == id => return Ok(None),
        (Creation::Bound(..), Bound(_)) => return Err(PlanError::ConflictingBinding),
        (Creation::Rejected(_, code), Rejected(r)) if code == r.reason => return Ok(None),
        // A ready or superseded task with a matching attempt already retired it.
        (Creation::Ready | Creation::Superseded, NotApplied(_)) => return Ok(None),
        _ => return Err(PlanError::ConflictingOutcome),
    };
    Ok(Some(plan))
}

#[cfg(test)]
mod tests;
