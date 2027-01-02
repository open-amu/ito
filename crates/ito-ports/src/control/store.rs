//! Storage facts and conditional writes for serialized binding control.

use ito_domain::{Binding, Revision, SelectionStatus, Task};

use super::{Action, ActionKind, Report};
use crate::store::{Claim, History, StoreFailure};

/// Outstanding work for a single verified binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pending {
    /// The call is owned by another worker. Do not overtake it.
    Dispatching,
    /// Query the original action, including any stop awaiting handle closure.
    Inspect {
        /// Issued action, including its original storage history.
        action: Action,
        /// Next stop slot to query. Zero for other controls.
        offset: usize,
    },
}

/// A coherent view of a binding and its control effects.
pub struct ControlSnapshot {
    /// Task including current intent and verified phase.
    pub task: Task,
    /// Ownership of this task's output.
    pub claim: Claim,
    /// Open delivery, if any.
    pub pending: Option<Pending>,
    /// Complete layout width for a pending selection inspection, zero otherwise.
    pub inspection_slots: usize,
    /// A retired binding is never reactivated or stopped again.
    pub retired: bool,
    /// New writes are blocked until an independent inventory is accepted.
    pub recovery_required: bool,
}

/// A proposal grants no right to perform I/O. The store rechecks the exact
/// revision, ownership, active lifetime and outstanding delivery, if any.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Proposal {
    revision: Revision,
    grant: Grant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Grant {
    Unblocked(Binding, ActionKind),
    InterruptSelection(Action),
}

impl Proposal {
    /// Select a control only for a verified writer under the latest intent.
    pub fn for_binding(task: &Task, binding: Binding) -> Option<Self> {
        Self::for_pending(task, binding, None)
    }

    /// Only removal can replace a selection whose sender has relinquished
    /// its call. Retain the entire prior key so a late reply that wins the
    /// race invalidates this proposal even when the task revision is unchanged.
    pub fn for_pending(task: &Task, binding: Binding, pending: Option<Pending>) -> Option<Self> {
        let kind = task.binding_action(binding)?;
        let grant = match pending {
            None => Grant::Unblocked(binding, kind),
            Some(Pending::Inspect { action, offset: 0 }) if kind == ActionKind::Stop => {
                let ActionKind::Select(key) = action.kind else {
                    return None;
                };
                if action.binding != binding
                    || action.legacy_stop_attempt.is_some()
                    || task.selection() != Some(SelectionStatus::Pending(key))
                {
                    return None;
                }
                Grant::InterruptSelection(action)
            }
            Some(Pending::Dispatching | Pending::Inspect { .. }) => return None,
        };
        Some(Self {
            revision: task.revision(),
            grant,
        })
    }

    /// Target to revalidate under the writer transaction.
    pub fn binding(self) -> Binding {
        match self.grant {
            Grant::Unblocked(binding, _) => binding,
            Grant::InterruptSelection(action) => action.binding,
        }
    }

    /// Operation authorized if this proposal still matches.
    pub fn kind(self) -> ActionKind {
        match self.grant {
            Grant::Unblocked(_, kind) => kind,
            Grant::InterruptSelection(_) => ActionKind::Stop,
        }
    }

    /// Retire this delivery only in the same transaction as the new stop.
    /// It proves neither refusal nor successful priority installation.
    pub fn interrupted_selection(self) -> Option<Action> {
        match self.grant {
            Grant::Unblocked(..) => None,
            Grant::InterruptSelection(action) => Some(action),
        }
    }

    /// Never replace a selection inherited from a backup. New payload work
    /// also waits for the survey. Unblocked stops and pauses remain safe.
    pub fn requires_verified_history(self) -> bool {
        match self.grant {
            Grant::InterruptSelection(_)
            | Grant::Unblocked(_, ActionKind::Select(_) | ActionKind::Resume) => true,
            Grant::Unblocked(_, ActionKind::Pause | ActionKind::Stop) => false,
        }
    }
}

/// Result of one bounded control step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// Nothing to send or a delivery is already owned by another worker.
    Idle,
    /// A new selection must be driven with the original physical root.
    /// This hint grants no authority and has not contacted the writer.
    SelectionRequired,
    /// A call may have run. Only a lookup may follow.
    Uncertain,
    /// The action did not run. A rejected selection restores the earlier
    /// confirmed choice or no choice. Reload before accepting a new version.
    NotApplied,
    /// The selection was rejected. Pause the writer and submit a new version.
    PauseRequired,
    /// Observed pause, resume or exact selection readback was persisted.
    Applied,
    /// A new seal or observation revealed missing slots or moved the next
    /// live slot beyond the reported page. Queue a read-only inspection
    /// for this binding without delay. Never resend the stop.
    Paging,
    /// Stop accepted, but waiting for a seal, handle closure or a driver
    /// that made no progress. Back off before inspecting again.
    Stopping,
    /// This binding's entire inventory is retired.
    Drained,
}

/// Host-only port. No database transaction survives returning to the caller.
pub trait ControlStore {
    /// Read the registered writer and its outstanding work. A mismatched
    /// lifetime returns [`StoreFailure::UnmatchedBinding`] before any driver call.
    fn control_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<ControlSnapshot, StoreFailure>;

    /// Atomically grant the only permission to dispatch this proposal.
    /// A selection has a separate lease requirement and returns
    /// [StoreFailure::InvalidPlan] here. Use
    /// [super::SelectionControlStore::begin_selection] for that action.
    /// An interrupting stop must retire exactly the uncertain selection in
    /// [Proposal::interrupted_selection] within this history and transaction.
    /// Ignore its later reports. Release still requires the stop's own seal.
    fn begin_control(&self, history: History, proposal: Proposal) -> Result<Action, StoreFailure>;

    /// Complete the call or lookup for exactly this delivery. A mismatched
    /// report must leave the requested action available for a later lookup
    /// and commit separately before returning [`StoreFailure::UnmatchedReply`].
    fn finish_control(
        &self,
        history: History,
        expected: Action,
        report: Report,
    ) -> Result<Progress, StoreFailure>;

    /// Correlate a late notification in the active history. As for
    /// [`Self::finish_control`], compare observations per child. A conflict
    /// within any lifetime invalidates the entire page.
    fn record_control(&self, history: History, report: Report) -> Result<Progress, StoreFailure>;
}
