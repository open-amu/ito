//! Correlate creation evidence without discarding a newer attempt or a late writer.

use ito_domain::{CreateOutcome, Creation, Task, TransitionError};
use ito_ports::{delivery::CreateEvidence, store::CommitPlan};

use crate::PlanError;

/// Reconcile a live response or an inventory result against the latest intent.
///
/// `Ok(None)` leaves an existing decision intact. Incompatible accounts of a
/// writer produce a quarantine plan, with the same commit guards as any other
/// transition. A new binding during quarantine extends the inventory and, if
/// removed, the stop targets. It never clears quarantine. For an older writer
/// on this execution, the store must verify the retired delivery and its
/// non-execution proof before freezing the output.
pub fn reconcile_create(
    current: &Task,
    evidence: CreateEvidence,
) -> Result<Option<CommitPlan>, PlanError> {
    use CreateEvidence::{Bound, NotApplied, OutcomeUnknown, Rejected};

    let attempt = evidence.attempt();
    current.check_execution(attempt.execution)?;
    if current.last_attempt() != Some(attempt.number) {
        if let Bound(binding) = evidence {
            return Ok(CommitPlan::historical_writer(current, binding)?);
        }
        // Rechecking a known historical conflict cannot clear it or settle
        // the successor. Only an additional writer brings new information.
        if current
            .writers()
            .historical()
            .iter()
            .any(|writer| writer.attempt == attempt)
        {
            return Ok(None);
        }
        return Err(TransitionError::UnexpectedAttempt.into());
    }

    let observed = match (current.creation(), evidence) {
        (Creation::Dispatching(_), OutcomeUnknown(_)) => {
            return Ok(Some(CommitPlan::uncertain(current, attempt)?));
        }
        (_, OutcomeUnknown(_)) => return Ok(None),
        (Creation::Dispatching(_) | Creation::Uncertain(_), Bound(binding)) => {
            return Ok(Some(CommitPlan::bind(current, binding)?));
        }
        (Creation::Dispatching(_) | Creation::Uncertain(_), Rejected(rejection)) => {
            return Ok(Some(CommitPlan::reject(current, rejection)?));
        }
        (Creation::Dispatching(_) | Creation::Uncertain(_), NotApplied(proof)) => {
            return Ok(Some(CommitPlan::not_applied(current, proof)?));
        }
        (_, Bound(binding)) => CreateOutcome::Bound(binding.id),
        (_, Rejected(rejection)) => CreateOutcome::Rejected(rejection.reason),
        (_, NotApplied(evidence)) => CreateOutcome::NotApplied(evidence.proof),
    };
    Ok(CommitPlan::compare_create_outcome(
        current, attempt, observed,
    )?)
}

#[cfg(test)]
mod tests;
