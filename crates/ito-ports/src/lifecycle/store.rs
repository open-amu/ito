//! Storage facts and conditional writes for serialized binding control.

use core::fmt;

use ito_domain::{Binding, Revision, Session, Task};

use super::{Action, ActionKind, Report};
use crate::{
    service::History,
    store::{Claim, StoreFailure},
};

/// Outstanding work for a single verified binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pending {
    /// The call is owned by another worker. Do not overtake it.
    Dispatching,
    /// Query the original action, including any stop awaiting handle closure.
    Inspect(Action),
}

/// A coherent view of a binding and its control effects.
pub struct Snapshot {
    /// Task including current intent and verified phase.
    pub task: Task,
    /// Ownership of this task's output.
    pub claim: Claim,
    /// Open delivery, if any.
    pub pending: Option<Pending>,
    /// A retired binding is never reactivated or stopped again.
    pub retired: bool,
    /// New writes are blocked until an independent inventory is accepted.
    pub recovery_required: bool,
}

/// A proposal grants no right to perform I/O. The store rechecks the exact
/// revision, ownership, active lifetime and absence of other open deliveries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Proposal {
    binding: Binding,
    revision: Revision,
    kind: ActionKind,
}

impl Proposal {
    /// Select a control only for a verified writer under the latest intent.
    pub fn for_binding(task: &Task, binding: Binding) -> Option<Self> {
        let kind = task.binding_action(binding)?;
        Some(Self {
            binding,
            revision: task.revision(),
            kind,
        })
    }

    /// Target to revalidate under the writer transaction.
    pub fn binding(self) -> Binding {
        self.binding
    }

    /// Operation authorized if this proposal still matches.
    pub fn kind(self) -> ActionKind {
        self.kind
    }
}

/// Result of one bounded control step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// Nothing to send or a delivery is already owned by another worker.
    Idle,
    /// A call may have run. Only a lookup may follow.
    Uncertain,
    /// The action did not run. The next step may replan.
    NotApplied,
    /// Observed pause or resume was persisted.
    Applied,
    /// Stop accepted. At least one handle may still be live.
    Stopping,
    /// This binding's entire inventory is retired.
    Drained,
}

/// Control dispatch or reconciliation failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// The driver for the original session is unavailable.
    DriverNotBuilt(Session),
    /// Incompatible driver session.
    WrongSession,
    /// The delivery or child inventory could not be correlated.
    UnmatchedEvidence,
    /// Neither the driver result nor the request to inspect it was confirmed.
    /// Retain this key and retry scheduling inspection when storage recovers.
    /// Never send the original control again.
    RetryInspection {
        /// The delivery that may still be marked as in flight.
        action: Action,
        /// Storage failure while recording the need for inspection.
        cause: StoreFailure,
    },
    /// Storage rejected a stale proposal or failed to persist a change.
    Storage(StoreFailure),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "binding control failed ({self:?})")
    }
}

impl core::error::Error for Failure {}

/// Host-only port. No database transaction survives returning to the caller.
pub trait LifecycleStore {
    /// Read the registered writer and its outstanding work.
    fn lifecycle(&self, history: History, binding: Binding) -> Result<Snapshot, Failure>;

    /// Atomically grant the only permission to dispatch this proposal.
    fn begin_control(&self, history: History, proposal: Proposal) -> Result<Action, Failure>;

    /// Complete the call or lookup for exactly this delivery. A mismatched
    /// report must leave the requested action available for a later lookup.
    fn finish_control(
        &self,
        history: History,
        expected: Action,
        report: Report,
    ) -> Result<Progress, Failure>;

    /// Correlate a late notification in the active history.
    fn record(&self, history: History, report: Report) -> Result<Progress, Failure>;
}
