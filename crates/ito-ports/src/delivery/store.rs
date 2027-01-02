//! Conditional create delivery, observation and read-only inventory tickets.

use alloc::vec::Vec;

use ito_domain::{Attempt, CreateAttempt, Task, TaskId};

use super::CreateEvidence;
use crate::store::{Claim, CommitPlan, History, StoreFailure};

/// Facts from a single short read. Permission follows a successful commit only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliverySnapshot {
    /// Latest control and delivery observations.
    pub task: Task,
    /// Actual owner of the managed output.
    pub claim: Claim,
    /// First safe number in this storage history, absent on exhaustion.
    pub next: Option<Attempt>,
    /// An independent survey must account for the lost history first.
    pub recovery_required: bool,
    /// A finished queued task still needs a picker for a sharing goal.
    /// A fresh verified grant is always required before uploading.
    pub sharing_due: bool,
    /// Current individual transfer settings in this same snapshot.
    pub transfer: crate::network::TransferSettings,
    /// A named group refused before a priority grant, with no effective
    /// fallback or superseding choice. Probe its files before handing the
    /// group to the first dispatch of a fresh execution.
    pub displaced: Option<ito_domain::ManifestId>,
}

/// Storage responsibilities for transaction B, transaction C and read-only inventory.
pub trait DeliveryStore {
    /// Only one worker may hold a valid inventory ticket for an attempt.
    /// Copies grant no extra uses. Finish with [`Self::persist`], [`Self::suspend`]
    /// or [`Self::defer`]. On cancellation, call [`Self::relinquish`]. Dropping
    /// a ticket does not release it. A revision change or restart invalidates it.
    type Ticket: Copy;

    /// Inspect a task even if the initiating client is no longer connected.
    fn delivery_snapshot(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<Option<DeliverySnapshot>, StoreFailure>;

    /// Compare the plan and ownership under the writer lock. A non-execution
    /// proof always requires a live ticket. Validate any supplied ticket
    /// against the exact history, attempt and revision before applying it.
    fn persist(
        &self,
        history: History,
        plan: CommitPlan,
        ticket: Option<Self::Ticket>,
    ) -> Result<(), StoreFailure>;

    /// Reserve a due lookup for this attempt at its current task revision.
    /// Return no ticket for stale attempts, active cooldowns or a lookup
    /// already claimed by a worker.
    fn claim_inventory(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<Self::Ticket>, StoreFailure>;

    /// Archive an inconclusive observation and suspend the lookup.
    fn suspend(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// Return an incomplete lookup to pending with a cooldown and no evidence.
    fn defer(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// A trusted external signal can wake a suspended or deferred investigation
    /// early. Do not revoke a concurrent ticket or reopen cancelled work.
    fn resume(&self, history: History, attempt: CreateAttempt) -> Result<(), StoreFailure>;

    /// Return a failed investigation to pending without recording evidence.
    /// A consumed or superseded ticket must fail with [`StoreFailure::StalePlan`].
    fn relinquish(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// List due lookup keys, including earlier attempts. A suspended check of
    /// the current uncertain call becomes eligible after a longer cooldown.
    fn pending(&self, history: History, task: TaskId) -> Result<Vec<CreateAttempt>, StoreFailure>;

    /// Retain an uncorrelated notification separately from projection evidence.
    fn isolate(&self, history: History, evidence: CreateEvidence) -> Result<(), StoreFailure>;
}

/// One provisional place among ordinary waiting downloads. A later
/// move, even by a different task, invalidates this ordering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueRank {
    /// Relative position. Released tasks can leave gaps.
    pub place: core::num::NonZeroU64,
    /// Latest explicit move in this history, absent before the first move.
    pub latest: Option<crate::acceptance::OperationId>,
}
