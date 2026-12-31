//! A user policy edit orders future sharing without authorizing the current writer.

use crate::PlanError;
use ito_domain::Task;
use ito_ports::{acceptance::ConfigureSharing, store::CommitPlan};

/// Check the task and version after replay lookup. The store compares the
/// requested policy to its current value before recording the change.
pub fn plan_configure_sharing(
    command: ConfigureSharing,
    current: Option<&Task>,
) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::configure_sharing_intent(
        current.ok_or(PlanError::TaskNotFound)?,
        command,
    )?)
}

#[cfg(test)]
mod tests;
