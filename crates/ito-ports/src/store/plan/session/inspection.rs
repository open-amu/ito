//! Recheck the exact assignment without ever acquiring a second send right.

use super::{CommitPlan, History, SessionGuard};
use crate::{
    delivery::DeliverySnapshot,
    network::{NetworkAction, NetworkPhase, NetworkReadback, NetworkRecord, NetworkStatus},
};
use ito_domain::{DomainError, NetworkPolicy, NetworkSettings};

impl CommitPlan<NetworkRecord, SessionGuard> {
    /// A later failed or missing observation removes this binding from the
    /// active publication barrier. The historical high water mark stays put.
    pub fn invalidate(
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
        action: &NetworkAction,
    ) -> Result<Self, DomainError> {
        let current = status.latest.as_ref().ok_or(DomainError::NotReady)?;
        if current.phase != NetworkPhase::Confirmed
            || &current.action != action
            || !action.permitted(facts)
        {
            return Err(DomainError::StaleExecution);
        }
        Ok(Self::guarded(
            facts,
            status,
            NetworkRecord {
                action: action.clone(),
                phase: NetworkPhase::Unverified,
                overlap: NetworkSettings::CLOSED,
            },
        ))
    }

    /// Only the exact live physical observation can complete an outstanding send.
    /// Publication remains a separate, profile-wide decision.
    pub fn confirm(
        history: History,
        policy: &NetworkPolicy,
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
        readback: &NetworkReadback,
    ) -> Result<Self, DomainError> {
        let current = status.latest.as_ref().ok_or(DomainError::NotReady)?;
        if current.phase == NetworkPhase::Confirmed
            || current.action.history != history
            || &current.action.policy != policy
            || !current.action.permitted(facts)
            || !readback.matches(&current.action)
        {
            return Err(DomainError::StaleExecution);
        }
        Ok(Self::guarded(
            facts,
            status,
            NetworkRecord {
                phase: NetworkPhase::Confirmed,
                ..current.clone()
            },
        ))
    }
}
