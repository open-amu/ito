//! An unresolved action always takes precedence over new control intent.

use ito_domain::Binding;
use ito_ports::{
    lifecycle::{Action, ActionKind, Failure, Pending, Proposal, Snapshot},
    store::StoreFailure,
};

/// At most one driver operation for a binding in a scheduling step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Work {
    /// Already at target or another worker owns the outstanding call.
    Idle,
    /// Resolve an earlier call before interpreting the latest intent.
    Inspect(Action),
    /// Acquire the right to send this operation in a separate transaction.
    Dispatch(Proposal),
}

/// Opposite commands cannot overtake a still-running control effect.
pub fn plan(binding: Binding, facts: Snapshot) -> Result<Work, Failure> {
    if facts.task.execution() != binding.attempt.execution {
        return Err(Failure::UnmatchedEvidence);
    }
    if facts.retired {
        return Ok(Work::Idle);
    }
    if !facts.claim.permits_control(&facts.task, binding) {
        return Err(Failure::Storage(StoreFailure::StalePlan));
    }
    match facts.pending {
        Some(Pending::Dispatching) => Ok(Work::Idle),
        Some(Pending::Inspect(action)) if action.binding == binding => Ok(Work::Inspect(action)),
        Some(Pending::Inspect(_)) => Err(Failure::UnmatchedEvidence),
        None => Ok(Proposal::for_binding(&facts.task, binding)
            .filter(|p| !facts.recovery_required || p.kind() != ActionKind::Resume)
            .map_or(Work::Idle, Work::Dispatch)),
    }
}
