//! Control of one verified binding lifetime. Sending a stop and observing
//! the last closed handle are distinct steps, even if reported together.

mod selection;
mod store;

use alloc::vec::Vec;
use core::num::NonZeroU64;

use ito_domain::{Attempt, Binding, BindingId};

use crate::store::History;

pub use selection::{SelectionControlStore, SelectionDriver};
pub use store::{ControlSnapshot, ControlStore, Pending, Progress, Proposal};

pub use ito_domain::ControlEffect as ActionKind;

/// Durable correlation key issued only after a conditional commit.
/// Always match the full value, including the original storage epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Action {
    /// Storage history at authorization, retained across backup activation.
    pub history: History,
    /// Target lifetime, including session, generation and creation attempt.
    pub binding: Binding,
    /// Unique control delivery number in this storage history.
    pub id: NonZeroU64,
    /// Exact change authorized by the host.
    pub kind: ActionKind,
    /// An older store authorized this stop before control IDs existed.
    /// Inspect by the original binding and stop attempt. The assigned
    /// action ID is local to the upgraded store and must never be sent.
    pub legacy_stop_attempt: Option<Attempt>,
}

/// One verified member of a sealed stop inventory. All three terminal facts
/// must hold in the same snapshot. Native numbers can be recycled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Child {
    /// Stable child lifetime in this parent binding.
    pub lifetime: BindingId,
    /// Native handle within that lifetime.
    pub native: NonZeroU64,
    /// This child cannot write or restart automatically.
    pub stopped: bool,
    /// No remaining open handles to the output.
    pub closed: bool,
    /// The backend has detached the child.
    pub detached: bool,
}

impl Child {
    /// Whether this lifetime independently satisfies all stop obligations.
    pub fn drained(self) -> bool {
        self.stopped && self.closed && self.detached
    }
}

/// One stop lookup in a sealed inventory sorted by increasing child lifetime.
/// The store derives the next offset from durable facts. The driver need not
/// maintain a cursor, even when a lookup races a delayed notification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StopPageRequest {
    /// First missing slot, then the first unfinished one. Zero on dispatch.
    pub offset: usize,
    /// Maximum children in this reply. The sealed total may be much larger.
    pub limit: usize,
}

/// Driver observation about a specific control action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Call still pending or outcome unavailable. Poll without resending.
    Unknown,
    /// Authoritative proof that the old call ended without side effects.
    /// For Select this requires retaining the earlier effective priorities
    /// and handles intact. If the old set may have changed, use Unknown.
    NotApplied,
    /// Select alone. Priorities and pins are unchanged. A verified pause
    /// is required before proposing another selection version.
    PauseRequired,
    /// Pause or resume observed, or stop or selection accepted. Acceptance
    /// proves neither handle closure nor the installed priorities.
    Applied,
    /// Successful priority change and complete readback under the payload
    /// barrier, in manifest order including padding. A partial readback or
    /// a lost success notification must be reported as [Self::Unknown].
    Selected {
        /// One flag per slot. Only payloads in the exact selection are enabled.
        enabled: Vec<bool>,
    },
    /// Seal a nonempty inventory against new writers. The first reply can
    /// announce only the total at offset zero. Later replies can overlap,
    /// but membership, native handles and ranks must never change. Return
    /// [`Self::Unknown`] if the complete membership cannot yet be sealed.
    Stopping {
        /// Immutable number of distinct lifetimes, including drained ones.
        total: usize,
        /// Zero-based rank of the first child in lifetime order.
        offset: usize,
        /// One contiguous slice of that order. Within a slice, order on
        /// the wire is immaterial. For each lifetime, ignore equal or older
        /// observations. An advance and a regression within one child
        /// conflict. Never merge flags from separate observations.
        children: Vec<Child>,
    },
}

impl Outcome {
    /// Report a complete sealed inventory that fits in one reply. Never
    /// use this for a prefix or for a list of only the remaining children.
    pub fn stopping(children: Vec<Child>) -> Self {
        Self::Stopping {
            total: children.len(),
            offset: 0,
            children,
        }
    }
}

/// An observation must carry its own verified correlation key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    /// Control action the backend actually identified.
    pub action: Action,
    /// The reported outcome for this action.
    pub outcome: Outcome,
}

/// Calls operate on the exact session and binding in the supplied action.
/// Adapters must reject ambiguous native IDs and preserve existing files.
pub trait ControlDriver: crate::session::DriverSession {
    /// Send a newly committed action once. Lost answers return unknown.
    /// For stops, return at most the requested first page. Ignore the
    /// page for pause and resume. Selection dispatch requires a live
    /// payload handle and must go through [SelectionDriver::select].
    /// A newer stop in the same history and binding may interrupt an
    /// unresolved selection. Fence delayed work and close both pending and
    /// installed groups before reporting drainage. Never infer a refusal.
    fn control(&self, action: Action, page: StopPageRequest) -> Report;
    /// Read-only lookup, including after an engine restart. For a sealed
    /// stop supply the requested slice without reopening or resending the
    /// action. Repeated lookups must use the same sealed inventory. For a
    /// selection, query the original action without opening files again.
    /// Only [Outcome::Selected] proves the corresponding full readback.
    fn inspect_control(&self, action: Action, page: StopPageRequest) -> Report;
}
