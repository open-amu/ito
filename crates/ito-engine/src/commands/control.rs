//! Revoke or restore run intent without resetting the current create action.

use ito_domain::Task;
use ito_ports::{
    acceptance::{Pause, Resume},
    store::CommitPlan,
};

use crate::PlanError;

/// Recheck pause eligibility against the latest visible task.
pub fn plan_pause(command: Pause, current: Option<&Task>) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::pause(
        current.ok_or(PlanError::TaskNotFound)?,
        command,
    )?)
}

/// Recheck resume eligibility independently of driver acknowledgement.
pub fn plan_resume(command: Resume, current: Option<&Task>) -> Result<CommitPlan, PlanError> {
    Ok(CommitPlan::resume(
        current.ok_or(PlanError::TaskNotFound)?,
        command,
    )?)
}
