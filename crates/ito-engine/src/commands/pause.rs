//! Pause revokes create eligibility without erasing an outstanding delivery.

use ito_domain::Task;
use ito_ports::{acceptance::Pause, store::CommitPlan};

use crate::PlanError;

/// Plan a pause for the latest visible task. Writer observations remain unchanged.
pub fn plan_pause(command: Pause, current: Option<&Task>) -> Result<CommitPlan, PlanError> {
    let current = current.ok_or(PlanError::TaskNotFound)?;
    Ok(CommitPlan::pause(current, command)?)
}

#[cfg(test)]
mod tests;
