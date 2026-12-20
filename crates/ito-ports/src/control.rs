//! Control of one verified binding lifetime. Sending a stop and observing
//! the last closed handle are distinct steps, even if reported together.

mod store;

use alloc::vec::Vec;
use core::num::NonZeroU64;

use ito_domain::{Attempt, Binding, BindingId};

use crate::store::History;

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

/// Driver observation about a specific control action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Call still pending or outcome unavailable. Poll without resending.
    Unknown,
    /// Authoritative proof that the old call ended without side effects.
    NotApplied,
    /// Pause or resume observed, or stop request accepted without drain proof.
    Applied,
    /// Complete nonempty set of child lifetimes sealed against new writers.
    /// A single writer is represented by a singleton set. Partial inventories
    /// and ambiguous notifications must instead be reported as unknown.
    Stopping(Vec<Child>),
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
    fn control(&self, action: Action) -> Report;
    /// Read-only lookup, including after an engine restart.
    fn inspect_control(&self, action: Action) -> Report;
}
