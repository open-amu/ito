use ito_domain::{Creation, Task, TransitionError};
use ito_ports::{driver::CreateEvidence, store::CommitPlan};

use crate::PlanError;

/// Reconcile a live response or an inventory result against the latest intent.
///
/// `Ok(None)` means no new fact (duplicate, or timeout after confirmation).
/// Mismatches must be retained separately for investigation. They never produce
/// a plan that can advance the current projection or release its reservation.
pub fn reconcile_create(
    current: &Task,
    evidence: CreateEvidence,
) -> Result<Option<CommitPlan>, PlanError> {
    let attempt = match evidence {
        CreateEvidence::OutcomeUnknown(attempt) => attempt,
        CreateEvidence::Bound(binding) => binding.attempt,
    };
    current.check_execution(attempt.execution)?;

    match (current.creation(), evidence) {
        (Creation::Bound(number, existing), _) if number == attempt.number => {
            if let CreateEvidence::Bound(binding) = evidence
                && binding.id != existing
            {
                return Err(PlanError::ConflictingBinding);
            }
            Ok(None)
        }
        (Creation::Uncertain(number), CreateEvidence::OutcomeUnknown(_))
            if number == attempt.number =>
        {
            Ok(None)
        }
        (Creation::Dispatching(_), CreateEvidence::OutcomeUnknown(_)) => {
            Ok(Some(CommitPlan::uncertain(current, attempt)?))
        }
        (Creation::Dispatching(_) | Creation::Uncertain(_), CreateEvidence::Bound(binding)) => {
            Ok(Some(CommitPlan::bind(current, binding)?))
        }
        _ => Err(TransitionError::UnexpectedAttempt.into()),
    }
}

#[cfg(test)]
mod tests;
