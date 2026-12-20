//! Removal terminates intent while preserving in-flight and verified writer obligations.

use ito_domain::Task;
use ito_ports::{acceptance::Remove, store::CommitPlan};

use crate::PlanError;

/// End the intent without claiming that an outstanding writer has stopped.
///
/// Resolve retries against their original receipt before checking the version.
/// The current execution and delivery state remain commit preconditions.
pub fn plan_remove(command: Remove, current: Option<&Task>) -> Result<CommitPlan, PlanError> {
    let current = current.ok_or(PlanError::TaskNotFound)?;
    Ok(CommitPlan::remove(current, command)?)
}

#[cfg(test)]
mod tests;
