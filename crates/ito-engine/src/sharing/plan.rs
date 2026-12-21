//! Sharing settings always receive a fresh serial, even when a transition
//! changes only policy. A replay of an unchanged observation gets no grant.

use crate::{PlanError, checkpoint::next_snapshot};
use ito_domain::{Selection, SharingPolicy, SharingStats, Task};
use ito_ports::{
    checkpoint::Capture,
    store::{CommitPlan, History},
};

/// Seal a new host policy. The caller first compares it against the current
/// policy. Policy updates alone cannot change the driver's physical setting.
pub fn plan_configure_sharing(
    task: &Task,
    choice: Selection,
    capture: Capture,
    stats: SharingStats,
    policy: SharingPolicy,
) -> Result<CommitPlan, PlanError> {
    let snapshot = next_snapshot(task, choice, capture, stats)?;
    Ok(CommitPlan::configure_sharing(task, snapshot, policy)?)
}

/// Fence the new physical setting under a distinct checkpoint serial.
/// The store compares the policy and file group again at commit.
pub fn plan_sharing(
    history: History,
    task: &Task,
    choice: Selection,
    capture: Capture,
    stats: SharingStats,
    policy: SharingPolicy,
) -> Result<CommitPlan, PlanError> {
    let snapshot = next_snapshot(task, choice, capture, stats)?;
    Ok(CommitPlan::authorize_sharing(
        history, task, snapshot, policy,
    )?)
}
