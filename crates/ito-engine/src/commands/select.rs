//! Only a visible task can receive a selection. Storage must still verify
//! the full request and reserve the newly selected physical targets.

use ito_domain::{Selection, Task};
use ito_ports::{acceptance::Select, store::CommitPlan};

use crate::PlanError;

/// Propose a complete selection after resolving replay. A committed request
/// still needs a correlated priority readback before payload access.
pub fn plan_select(
    command: Select,
    current: Option<&Task>,
    choice: &Selection,
) -> Result<CommitPlan, PlanError> {
    let current = current.ok_or(PlanError::TaskNotFound)?;
    Ok(CommitPlan::select(current, command, choice)?)
}

#[cfg(test)]
mod tests;
