//! A network policy is a desired ceiling. Evaluating one execution also
//! requires the exact writer, output ownership and the live task intent.

mod session;
mod tracker;
pub use session::{NetworkProgress, plan_session, progress};
pub use tracker::{tracker_failed, tracker_families, tracker_selection};

#[cfg(test)]
mod tests;

use crate::PlanError;
use ito_domain::{
    Binding, Creation, DomainError, EffectiveNetwork, NetworkConditions, NetworkContext,
    NetworkPolicy, NetworkSettings, Revision,
};
use ito_ports::{
    delivery::DeliverySnapshot,
    network::{NetworkAction, NetworkPlan},
    store::{Claim, History},
};

/// Replace the complete profile policy without changing user task versions.
/// A replay of the current settings needs no transaction.
pub fn plan_configure(
    history: History,
    current: &NetworkPolicy,
    settings: NetworkSettings,
    conditions: NetworkConditions,
) -> Result<Option<NetworkPlan>, PlanError> {
    Ok(NetworkPlan::configure(
        history, current, settings, conditions,
    )?)
}

/// Count registrations that support the requested network route. Only
/// nonempty grants cost a share. Never divide a rate among more sessions
/// than can fit one connection and one byte per second each. The durable
/// activation check arbitrates excess requests even at that minimum.
pub fn budget_shares(
    settings: NetworkSettings,
    participants: impl IntoIterator<Item = ito_domain::NetworkCapabilities>,
) -> core::num::NonZeroU8 {
    use core::num::NonZeroU8;

    let Some(limits) = settings.limits() else {
        return NonZeroU8::MIN;
    };
    let max = [limits.download(), limits.upload()]
        .into_iter()
        .flatten()
        .fold(limits.connections(), u32::min);
    let count = participants
        .into_iter()
        .filter(|caps| caps.supports_route(settings.capabilities()))
        .take(usize::from(u8::try_from(max).unwrap_or(u8::MAX)))
        .count();
    NonZeroU8::new(u8::try_from(count).unwrap_or(u8::MAX)).unwrap_or(NonZeroU8::MIN)
}

/// Divide the aggregate policy across sessions without changing task facts.
pub fn plan_configure_shared(
    history: History,
    current: &NetworkPolicy,
    settings: NetworkSettings,
    conditions: NetworkConditions,
    budget_shares: core::num::NonZeroU8,
) -> Result<Option<NetworkPlan>, PlanError> {
    Ok(NetworkPlan::configure_shared(
        history,
        current,
        settings,
        conditions,
        budget_shares,
    )?)
}

/// Diagnostic decision for one writer. Never send a command on the strength
/// of this decision. Discard it when the task, conditions or policy change.
///
/// ```
/// use ito_engine::network::NetworkAssessment;
/// fn check(decision: &NetworkAssessment) { let _ = decision.binding(); }
/// ```
/// ```compile_fail
/// use ito_engine::network::NetworkAssessment;
/// fn check(decision: &NetworkAssessment) { let _ = decision.binding(); }
/// fn replace(decision: &mut NetworkAssessment, other: ito_domain::Binding) {
///     decision.binding = other;
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkAssessment {
    history: History,
    binding: Binding,
    revision: Revision,
    effective: EffectiveNetwork,
}

impl NetworkAssessment {
    /// Profile history used when reading policy and ownership.
    pub fn history(&self) -> History {
        self.history
    }

    /// Full execution, attempt and binding identity.
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// Task revision used to verify ownership and user intent.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Requested capabilities after all restrictions, including denial reasons.
    /// This is independent of the physical state of the session.
    pub fn effective(&self) -> &EffectiveNetwork {
        &self.effective
    }
}

/// Assess the current binding only. A host's output grant cannot replace
/// ownership in storage. No setting is eligible during reconciliation,
/// freeze, pause or removal. Re-read the task after any rejection.
pub fn assess(
    history: History,
    policy: &NetworkPolicy,
    facts: &DeliverySnapshot,
    binding: Binding,
    context: NetworkContext,
) -> Result<NetworkAssessment, PlanError> {
    let task = &facts.task;
    if task.execution() != binding.attempt.execution
        || task.creation() != Creation::Bound(binding.attempt.number, binding.id)
    {
        return Err(PlanError::UnmatchedBinding);
    }
    if task.is_released() || facts.claim != Claim::held_by(task) {
        return Err(PlanError::OwnershipUnverified);
    }
    if !NetworkAction::can_open(facts, binding) {
        return Err(DomainError::NotReady.into());
    }
    Ok(NetworkAssessment {
        history,
        binding,
        revision: task.revision(),
        effective: policy.evaluate(context).limited_by(facts.transfer.limits),
    })
}
