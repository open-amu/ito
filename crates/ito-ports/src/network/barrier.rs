//! A newer grant exposes only the overlap that survived every change
//! since the last profile-wide publication, including superseded sends.

use super::{
    NetworkAction, NetworkInspection, NetworkPhase, NetworkRecord, NetworkSequence, NetworkStatus,
};
use crate::store::History;
use ito_domain::{
    Binding, DomainError, NetworkCapabilities, NetworkContext, NetworkPolicy, NetworkSettings,
    SourcePrivacy,
};

/// Status of the other active bindings in this history. Only a fully
/// confirmed group permits committing a new activation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OtherBindings {
    /// Every other participant is current, or there are no others.
    Confirmed,
    /// New membership or a changed assignment must still be verified.
    /// It does not cancel an activation that already won its transaction.
    Waiting,
    /// At least one active binding has explicitly lost its physical proof.
    /// This takes precedence over ordinary changes to the group.
    Unverified,
}

impl NetworkStatus {
    pub(crate) fn next_sequence(&self) -> Result<NetworkSequence, DomainError> {
        self.last_issued
            .map_or(0, NetworkSequence::get)
            .checked_add(1)
            .and_then(NetworkSequence::new)
            .ok_or(DomainError::VersionExhausted)
    }

    // A full withdrawal may come from a worker without source evidence.
    // Retain the known private attribute without granting new permissions
    // under the stronger evidence (e.g. a private listener).
    pub(crate) fn successor_context(
        &self,
        history: History,
        binding: Binding,
        policy: &NetworkPolicy,
        mut context: NetworkContext,
    ) -> Result<NetworkContext, DomainError> {
        let Some(previous) = &self.latest else {
            return Ok(context);
        };
        let action = &previous.action;
        if action.history != history
            || action.binding != binding
            || action.policy.network_version() > policy.network_version()
            || (action.policy.network_version() == policy.network_version()
                && &action.policy != policy)
            || Some(action.sequence) > self.last_issued
        {
            return Err(DomainError::StaleExecution);
        }
        if action.context.privacy == SourcePrivacy::Private
            && context.privacy != SourcePrivacy::Private
        {
            if policy.evaluate(context).settings() != NetworkSettings::CLOSED {
                return Err(DomainError::StaleExecution);
            }
            context.privacy = SourcePrivacy::Private;
            context.user = NetworkCapabilities::NONE;
        }
        Ok(context)
    }

    /// Eligibility that has already crossed the publication barrier. A new
    /// participant must not erase another writer's previously verified range.
    pub fn published_settings(&self) -> NetworkSettings {
        let Some(record) = &self.latest else {
            return NetworkSettings::CLOSED;
        };
        // Historical values survive only as physical evidence for withdrawal.
        // An old publication watermark cannot make their overlap eligible.
        if !record.action.within_session_budget() {
            return NetworkSettings::CLOSED;
        }
        if record.phase == NetworkPhase::Confirmed && self.published >= Some(record.action.sequence)
        {
            record.action.settings()
        } else {
            record.overlap
        }
    }

    // A jump may have skipped a full withdrawal. A partially installed
    // replacement may preserve only overlap with the last published cohort.
    pub(crate) fn overlap(&self, action: &NetworkAction) -> NetworkSettings {
        let Some(previous) = &self.latest else {
            return NetworkSettings::CLOSED;
        };
        let old = &previous.action;
        // An edit never confirms a pending send. Reuse only a range
        // already published at the same limits, with unchanged authority.
        if old.control_version != action.control_version {
            return if previous.phase == NetworkPhase::Confirmed
                && self.published >= Some(old.sequence)
                && action.continuous_with(old)
            {
                old.settings()
            } else {
                NetworkSettings::CLOSED
            };
        }
        // Direct candidates are derived from source evidence, not a bit
        // in the settings. A newly eligible source needs its own barrier.
        if (old.effective().explicit_peer_denial().is_some()
            && action.effective().explicit_peer_denial().is_none())
            || action
                .policy
                .network_version()
                .get()
                .saturating_sub(old.policy.network_version().get())
                > 1
        {
            return NetworkSettings::CLOSED;
        }
        let previous = self.published_settings();
        let next = action.effective().settings();
        let overlap = previous.intersect(next);
        // A bare transport before a peer route could retain installed
        // limits outside the aggregate reservation during activation.
        if next.capabilities().uses_peer_budget() && !overlap.capabilities().uses_peer_budget() {
            return NetworkSettings::CLOSED;
        }
        overlap
    }
}

impl NetworkRecord {
    /// An unanswered expansion can preserve the old range. A contradiction
    /// or fence discredits that range too, including on later inspections.
    pub fn loses_proof(&self, reply: &NetworkInspection) -> bool {
        match reply {
            NetworkInspection::Pending => self.phase == NetworkPhase::Confirmed,
            NetworkInspection::Observed(value) if value.matches(&self.action) => false,
            NetworkInspection::Inconsistent
            | NetworkInspection::Observed(_)
            | NetworkInspection::Fenced(_) => self.has_proof(),
        }
    }

    /// Whether inhibition must also discard durable confirmation or overlap.
    pub fn has_proof(&self) -> bool {
        match self.phase {
            NetworkPhase::Confirmed => true,
            NetworkPhase::Pending => self.overlap != NetworkSettings::CLOSED,
            NetworkPhase::Unverified => false,
        }
    }
}
