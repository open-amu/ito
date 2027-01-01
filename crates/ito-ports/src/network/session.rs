//! A policy version can cover several changes in source evidence. Order
//! actual sends separately so a late reply cannot reopen an older route.

use super::{NetworkStage, NetworkStore, OtherBindings};
use crate::{
    delivery::{DeliverySnapshot, DeliveryStore},
    store::{Claim, CommitPlan, History, StoreFailure},
};
use core::num::NonZeroU64;
use ito_domain::{
    Binding, ControlVersion, Creation, Desired, EffectiveNetwork, NetworkContext, NetworkPolicy,
    NetworkSettings, Revision,
};

/// Send order within one profile history, independent of policy changes.
///
/// ```
/// use ito_ports::network::NetworkSequence;
/// assert!(NetworkSequence::new(0).is_none());
/// ```
/// ```compile_fail
/// use ito_ports::network::NetworkSequence;
/// assert!(NetworkSequence::new(0).is_none());
/// let _ = NetworkSequence(core::num::NonZeroU64::MAX);
/// ```
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NetworkSequence(NonZeroU64);

impl NetworkSequence {
    /// Reject zero and values outside the signed storage range.
    pub fn new(raw: u64) -> Option<Self> {
        if raw > i64::MAX as u64 {
            return None;
        }
        NonZeroU64::new(raw).map(Self)
    }

    /// The durable high water mark is scoped to one storage epoch.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// Independent restrictions from the task's accepted control version.
/// Neither a preferred file nor a positive rate grants network access.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferSettings {
    /// Individual ceilings after profile allocation.
    pub limits: ito_domain::TaskLimits,
    /// Files to request first within the accepted selection.
    pub first: crate::files::FilePreference,
    /// Later of the last nonlocal change and the penultimate limits
    /// command. Two unseen limits could hide an intervening restriction.
    /// Only queue, preference and limit edits can carry this bound.
    pub continuous_from: Option<ControlVersion>,
}

/// Facts used to select the absolute policy for one writer. A copy is a
/// correlation key only. Only the successful issuer may send this setting.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkAction {
    /// Storage identity that granted this action.
    pub history: History,
    /// Exact execution, attempt and writer lifetime.
    pub binding: Binding,
    /// Globally ordered send in this history.
    pub sequence: NetworkSequence,
    /// Distinguishes the safe intersection from a published expansion.
    pub stage: NetworkStage,
    /// Task revision at issue, unaffected by subsequent progress.
    pub revision: Revision,
    /// User authority at issue, invalidated even by pause followed by resume.
    pub control_version: ControlVersion,
    /// Versioned host intent, including restrictions at selection time.
    pub policy: NetworkPolicy,
    /// Immutable evidence used to reconstruct every denial.
    pub context: NetworkContext,
    /// Immutable task settings at issue.
    pub transfer: TransferSettings,
}

impl NetworkAction {
    /// Reconstruct the desired ceiling and denials. Drivers must use
    /// [Self::settings] for the actual send and any physical readback.
    pub fn effective(&self) -> EffectiveNetwork {
        match self.stage {
            NetworkStage::Prepare(_) | NetworkStage::Activate(_) => self
                .policy
                .evaluate(self.context)
                .limited_by(self.transfer.limits),
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                self.policy.evaluate_historical(self.context)
            }
        }
    }
}

/// A confirmed observation does not survive as a live network permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkPhase {
    /// The sender may have crashed. Only inspection can complete this send.
    Pending,
    /// The requested settings and physical resources agreed at inspection.
    Confirmed,
    /// An inspection invalidated a prior grant or overlap. This sequence cannot be
    /// sent again, and no other writer may rely on the old confirmation.
    Unverified,
}

/// One latest assignment per binding. Publication waits for all live participants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkRecord {
    /// Current request and the evidence used to derive it.
    pub action: NetworkAction,
    /// Safe intersection through every unfinished replacement.
    pub overlap: NetworkSettings,
    /// Whether this binding has supplied an exact readback.
    pub phase: NetworkPhase,
}

/// Current binding and profile barrier from one storage snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkStatus {
    /// None before the first durable assignment in this history.
    pub latest: Option<NetworkRecord>,
    /// Last send covered by a completed profile-wide readback.
    pub published: Option<NetworkSequence>,
    /// Includes inactive writers, so ending a session never recycles a number.
    pub last_issued: Option<NetworkSequence>,
    /// All current participants have acknowledged this profile version.
    pub settled: bool,
    /// Excludes this binding, which owes a readback after each new send.
    pub other_bindings: OtherBindings,
}

/// One storage read, including the authority that can invalidate this assignment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkSessionSnapshot {
    /// Current host policy, possibly newer than the last assignment.
    pub policy: NetworkPolicy,
    /// Task, output claim and recovery barrier in the same transaction.
    pub facts: DeliverySnapshot,
    /// Current assignment and publication frontier for this binding.
    pub status: NetworkStatus,
}

/// A guarded change to a network assignment, never a user task write.
pub type SessionPlan = CommitPlan<NetworkRecord, crate::store::SessionGuard>;

/// Each write rechecks the live task, claim, policy and profile barrier
/// inside one short transaction. Return stale rather than overwriting a race.
pub trait NetworkSessionStore: NetworkStore + DeliveryStore {
    /// Load all planning facts atomically before or after a driver call.
    /// A missing task is stale. Do not retain a transaction in the result.
    fn session_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<NetworkSessionSnapshot, StoreFailure>;

    /// Read this binding and the entire profile's publication barrier together.
    fn network_status(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<NetworkStatus, StoreFailure>;

    /// Read the first selection in this history, including its original denials.
    /// This never grants another send or substitutes for a live inspection.
    fn network_origin(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<Option<NetworkAction>, StoreFailure>;

    /// Commit issuance once or record one matching observation. On an unknown
    /// outcome, reload. An existing action always goes to inspection first.
    /// Reserve the aggregate profile capacity in the activation transaction.
    /// `QuotaExceeded` leaves the preparation intact and issues no send right.
    /// The caller can withdraw another binding and retry after confirmation.
    fn commit_session(&self, plan: &SessionPlan) -> Result<(), StoreFailure>;
}

impl NetworkAction {
    /// Withdrawal remains possible for known frozen or paused writers. Opening
    /// any route requires the sole current binding and an active output claim.
    pub fn permitted(&self, facts: &DeliverySnapshot) -> bool {
        let task = &facts.task;
        let binding = self.binding;
        if self.transfer != facts.transfer
            || task.execution() != binding.attempt.execution
            || task.control_version() != self.control_version
            || task.revision().get() < self.revision.get()
            || task.is_released()
            || facts.claim != Claim::held_by(task)
            || !task.writers().contains(binding)
        {
            return false;
        }
        self.effective().settings() == NetworkSettings::CLOSED || Self::can_open(facts, binding)
    }

    /// Only this writer may receive a nonempty assignment. All other known
    /// participants can still acknowledge withdrawal during a profile change.
    pub fn can_open(facts: &DeliverySnapshot, binding: Binding) -> bool {
        let task = &facts.task;
        task.execution() == binding.attempt.execution
            && !task.is_released()
            && facts.claim == Claim::held_by(task)
            && !facts.recovery_required
            && !task.is_frozen()
            && task.desired() == Desired::Run
            && task.creation() == Creation::Bound(binding.attempt.number, binding.id)
            && task.writers().binding_paused(binding) == Some(false)
    }
}
