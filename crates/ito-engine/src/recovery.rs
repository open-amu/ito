//! Startup and reconnection share the same facts as live reconciliation.
//! Recovery never schedules another create from a missing response.

use ito_domain::{Creation, Desired, Recheck, Session};
use ito_ports::{delivery::DeliverySnapshot, store::Claim};

/// Scheduling hint after a single pass. This never grants dispatch authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryState {
    /// A new transaction B can be planned by the scheduler.
    ReadyToCreate,
    /// Use managed selection control with the original root. It inspects
    /// any existing action before requesting another send right.
    SelectionPending,
    /// Keep the current execution and any outstanding work.
    Retained,
    /// No new writes until conflicts or the profile hold are resolved.
    Frozen,
    /// A removed owner has relinquished its claim.
    Released,
    /// No compatible adapter for the original session. Keep all obligations.
    DriverNotBuilt(Session),
}

/// A scheduler cannot use the create action alone to decide readiness.
pub fn classify(snapshot: &DeliverySnapshot) -> RecoveryState {
    let task = &snapshot.task;
    if task.is_frozen() || snapshot.recovery_required {
        RecoveryState::Frozen
    } else if task.is_released() {
        RecoveryState::Released
    } else if task.is_dispatchable()
        && snapshot.claim == Claim::held_by(task)
        && snapshot.next.is_some()
    {
        RecoveryState::ReadyToCreate
    } else if matches!(task.creation(), Creation::Bound(..))
        && (task.desired() == Desired::Run || task.recheck() == Recheck::Scanning)
        && matches!(
            task.selection(),
            Some(ito_domain::SelectionStatus::Pending(_))
        )
        && snapshot.claim == Claim::held_by(task)
    {
        RecoveryState::SelectionPending
    } else {
        RecoveryState::Retained
    }
}
