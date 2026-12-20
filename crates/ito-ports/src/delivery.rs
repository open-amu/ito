//! Trusted host operations for delivery workers, separate from command authority.

use alloc::vec::Vec;
use ito_domain::{Attempt, CreateAttempt, Task, TaskId};

use crate::{
    driver::{CreateEvidence, ProfileInventory},
    service::History,
    store::{Claim, CommitPlan, StoreFailure},
};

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
}

/// Storage responsibilities for transaction B, transaction C and read-only inventory.
pub trait DeliveryStore {
    /// One-use inventory lease tied to a revision and storage history.
    type Ticket: Copy;

    /// Inspect a task even if the initiating client is no longer connected.
    fn delivery(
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

    /// Claim at most one due investigation, rechecking its cooldown and current revision.
    fn lease(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<Self::Ticket>, StoreFailure>;

    /// Archive an inconclusive observation and suspend its exact lease.
    fn suspend(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// Return an incomplete lookup to pending with a cooldown and no evidence.
    fn defer(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// A trusted external signal can wake a suspended or deferred investigation
    /// early. Do not revoke a concurrent lease or reopen cancelled work.
    fn resume(&self, history: History, attempt: CreateAttempt) -> Result<(), StoreFailure>;

    /// Return a failed investigation to pending without recording evidence.
    /// A consumed or reissued lease must fail with [`StoreFailure::StalePlan`].
    fn relinquish(&self, ticket: Self::Ticket) -> Result<(), StoreFailure>;

    /// List due lookup keys, including earlier attempts. A suspended check of
    /// the current uncertain call becomes eligible after a longer cooldown.
    fn pending(&self, history: History, task: TaskId) -> Result<Vec<CreateAttempt>, StoreFailure>;

    /// Retain an uncorrelated notification separately from projection evidence.
    fn isolate(&self, history: History, evidence: CreateEvidence) -> Result<(), StoreFailure>;

    /// Verify every remaining stop obligation and delete only this execution's
    /// claim. False means evidence is still missing.
    fn release_claim(&self, history: History, plan: CommitPlan) -> Result<bool, StoreFailure>;
}

/// A restore can lose entire tasks. The barrier is profile-wide even when
/// the backup is empty. The watermark invalidates a concurrent stale survey.
pub trait RecoveryStore {
    /// A keyset page of owners and unresolved late writers. No transaction
    /// survives this call. Scheduling must recheck every task before acting.
    fn recovery_page(
        &self,
        history: History,
        after: Option<TaskId>,
        limit: core::num::NonZeroU16,
    ) -> Result<Vec<TaskId>, StoreFailure>;

    /// Capture a durable event watermark while dispatch is blocked.
    fn recovery_watermark(&self, history: History) -> Result<Option<u64>, StoreFailure>;

    /// Check the survey and commit all hold transitions or none.
    fn verify_inventory(
        &self,
        history: History,
        watermark: u64,
        survey: ProfileInventory,
    ) -> Result<bool, StoreFailure>;
}
