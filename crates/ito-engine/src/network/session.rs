//! Issuance is distinct from publication. A driver can apply a restriction
//! immediately, but one early readback cannot release a wider profile.

use crate::PlanError;
use ito_domain::{Binding, NetworkContext, NetworkPolicy, NetworkSettings};
use ito_ports::{
    delivery::DeliverySnapshot,
    network::{
        NetworkAction, NetworkHold, NetworkPhase, NetworkReadback, NetworkStatus, SessionPlan,
    },
    store::History,
};

/// The maximum visible range for this observation, never a reusable grant.
/// Check current policy and source authority before any new external work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkProgress {
    /// No fresh proof. Schedule read-only inspection with backoff.
    Pending(NetworkSettings),
    /// This writer is verified. Other live participants still owe proof.
    Restricted(NetworkSettings),
    /// The group verified its intersections. Schedule the second stage
    /// without delay, gathering fresh evidence for this same binding.
    Prepared(NetworkSettings),
    /// Closure was observed for a locally blocked writer. Honor the hold's
    /// wakeup advice even if no new policy or task event arrives.
    Deferred(NetworkHold),
    /// This exact setting is covered by a completed profile-wide barrier.
    Ready(NetworkSettings),
}

impl NetworkProgress {
    /// Maximum allowed by both the previous and requested settings until publication.
    pub fn settings(self) -> NetworkSettings {
        match self {
            Self::Deferred(_) => NetworkSettings::CLOSED,
            Self::Pending(settings)
            | Self::Restricted(settings)
            | Self::Prepared(settings)
            | Self::Ready(settings) => settings,
        }
    }
}

/// Return an issue plan only for a new setting or authority. Resolving an
/// identical request never consumes another sequence, even after a crash.
pub fn plan_session(
    history: History,
    policy: &NetworkPolicy,
    facts: &DeliverySnapshot,
    binding: Binding,
    context: NetworkContext,
    status: &NetworkStatus,
) -> Result<Option<SessionPlan>, PlanError> {
    Ok(SessionPlan::issue(
        history, policy, facts, binding, context, status,
    )?)
}

/// Reconcile a live observation with the latest durable barrier. A new
/// version on any binding can withhold an expansion. An older, incomplete
/// grant only permits its saved overlap. Reject stale or unrelated evidence.
pub fn progress(
    action: &NetworkAction,
    status: &NetworkStatus,
    observed: Option<&NetworkReadback>,
) -> Option<NetworkProgress> {
    let record = status.latest.as_ref().filter(|row| &row.action == action)?;
    let Some(observed) = observed else {
        // A previous confirmation does not tell us what a restarted driver
        // is doing now. An outstanding send can only preserve its overlap.
        return Some(NetworkProgress::Pending(match record.phase {
            NetworkPhase::Pending => status.published_settings(),
            NetworkPhase::Confirmed | NetworkPhase::Unverified => NetworkSettings::CLOSED,
        }));
    };
    if !observed.matches(action) || record.phase != NetworkPhase::Confirmed {
        return None;
    }
    if !status.covers(action) {
        return Some(NetworkProgress::Restricted(status.published_settings()));
    }
    if action.needs_activation() {
        return Some(NetworkProgress::Prepared(observed.actual));
    }
    Some(NetworkProgress::Ready(observed.actual))
}
