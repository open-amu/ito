//! A fresh inspection of the prepared assignment is needed even after
//! publication. A cached confirmation must never reopen a restarted driver.

use super::{CommitPlan, SessionGuard};
use crate::{
    delivery::DeliverySnapshot,
    network::{NetworkAction, NetworkReadback, NetworkRecord, NetworkStage, NetworkStatus},
};
use ito_domain::DomainError;

impl CommitPlan<NetworkRecord, SessionGuard> {
    /// Upgrade an already published preparation with a new durable send right.
    /// The full group must still satisfy the barrier at commit. Later
    /// membership changes gate publication and the next activation.
    pub fn activate(
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
        readback: &NetworkReadback,
    ) -> Result<Self, DomainError> {
        let prepared = &status.latest.as_ref().ok_or(DomainError::NotReady)?.action;
        if !prepared.needs_activation() || !status.covers(prepared) {
            return Err(DomainError::NotReady);
        }
        if !prepared.permitted(facts) || !readback.matches(prepared) {
            return Err(DomainError::StaleExecution);
        }
        let action = NetworkAction {
            stage: NetworkStage::Activate(prepared.sequence),
            sequence: status.next_sequence()?,
            revision: facts.task.revision(),
            ..prepared.clone()
        };
        Ok(Self::pending(facts, status, action, prepared.settings()))
    }
}
