//! Plan one setting change without granting a transfer or changing the selected files.

use crate::PlanError;
use ito_domain::Task;
use ito_ports::{acceptance::ConfigureTask, store::CommitPlan};

/// Check the task and version after replay lookup. Acceptance still
/// checks the current setting and any attachment in the transaction.
pub fn plan_configure_task(
    command: ConfigureTask,
    current: Option<&Task>,
) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::configure_task(
        current.ok_or(PlanError::TaskNotFound)?,
        command,
    )?)
}

#[cfg(test)]
mod tests;
