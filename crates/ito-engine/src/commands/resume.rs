//! Resume preserves delivery history and any independent freeze.

use ito_domain::Task;
use ito_ports::{acceptance::Resume, store::CommitPlan};

use crate::PlanError;

/// Plan a return to run intent. Dispatch and writer controls still need authorization.
pub fn plan_resume(command: Resume, current: Option<&Task>) -> Result<CommitPlan, PlanError> {
    let current = current.ok_or(PlanError::TaskNotFound)?;
    Ok(CommitPlan::resume(current, command)?)
}

#[cfg(test)]
mod tests;
