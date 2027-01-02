//! An explicit recheck preserves intent, including a pause.

use crate::PlanError;
use ito_domain::Task;
use ito_ports::{acceptance::Recheck, store::CommitPlan};

/// Require the observed intent and a recoverable choice.
pub fn plan_request_recheck(
    command: Recheck,
    current: Option<&Task>,
) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::recheck(
        current.ok_or(PlanError::TaskNotFound)?,
        command,
    )?)
}

#[cfg(test)]
mod tests;
