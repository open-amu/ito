//! An unresolved action always takes precedence over a new intent.

use ito_domain::Binding;
use ito_ports::control::{Action, ActionKind, ControlSnapshot, Pending, Proposal};

use crate::PlanError;

/// At most one driver operation for a binding in a scheduling step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Work {
    /// Already at target or another worker owns the outstanding call.
    Idle,
    /// Resolve an earlier call before interpreting the latest intent.
    Inspect {
        /// Original delivery key. A change of page never issues a new key.
        action: Action,
        /// Storage-selected offset in the stop inventory, zero otherwise.
        offset: usize,
    },
    /// Acquire the right to send this operation in a separate transaction.
    Dispatch(Proposal),
}

/// Opposite commands cannot overtake a still-running control effect.
pub fn plan_control(binding: Binding, facts: ControlSnapshot) -> Result<Work, PlanError> {
    facts.task.check_execution(binding.attempt.execution)?;
    if !facts.task.writers().contains(binding) {
        return Err(PlanError::UnmatchedBinding);
    }
    if facts.retired {
        return Ok(Work::Idle);
    }
    if !facts.claim.permits_control(&facts.task, binding) {
        return Err(PlanError::OwnershipUnverified);
    }
    match facts.pending {
        Some(Pending::Dispatching) => Ok(Work::Idle),
        Some(Pending::Inspect { action, offset }) if action.binding == binding => {
            Ok(Work::Inspect { action, offset })
        }
        Some(Pending::Inspect { .. }) => Err(PlanError::UnmatchedBinding),
        None => Ok(Proposal::for_binding(&facts.task, binding)
            .filter(|p| !facts.recovery_required || p.kind() != ActionKind::Resume)
            .map_or(Work::Idle, Work::Dispatch)),
    }
}

#[cfg(test)]
mod tests;
