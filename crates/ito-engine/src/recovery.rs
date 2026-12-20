//! Startup and reconnection share the same facts as live reconciliation.
//! Recovery never schedules another create from a missing response.

use ito_domain::{Binding, CreateAttempt, Creation, Desired, Session, Task};
use ito_ports::{delivery::DeliverySnapshot, store::Claim};

/// Scheduling hint after a single pass. This never grants dispatch authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryState {
    /// A new transaction B can be planned by the scheduler.
    ReadyToCreate,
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
    } else if task.creation() == Creation::Ready
        && task.desired() == Desired::Run
        && snapshot.claim == Claim::held_by(task)
        && snapshot.next.is_some()
    {
        RecoveryState::ReadyToCreate
    } else {
        RecoveryState::Retained
    }
}

/// Enumerate every verified lifetime, including both sides of a quarantine.
/// The lifecycle planner checks retirement and the latest intent separately.
pub fn bindings(task: &Task) -> impl Iterator<Item = Binding> + '_ {
    let execution = task.execution();
    let bound = match task.creation() {
        Creation::Bound(number, id) => Some(Binding {
            attempt: CreateAttempt { execution, number },
            id,
        }),
        _ => None,
    };
    let conflicts = task.last_attempt().into_iter().flat_map(move |number| {
        task.quarantined_writers().iter().map(move |&id| Binding {
            attempt: CreateAttempt { execution, number },
            id,
        })
    });
    bound
        .into_iter()
        .chain(conflicts)
        .chain(task.historical_writers().iter().copied())
}
