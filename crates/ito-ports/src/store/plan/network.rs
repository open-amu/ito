//! A configuration edit has a profile history in place of task side effects.
//! A restored copy cannot accept the original plan even at the same version.

use super::CommitPlan;
use crate::store::History;
use ito_domain::{DomainError, NetworkConditions, NetworkPolicy, NetworkSettings};

impl CommitPlan<NetworkPolicy, History> {
    /// Prepare a host edit. Unchanged inputs need no commit or transmission.
    pub fn configure(
        history: History,
        current: &NetworkPolicy,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<Option<Self>, DomainError> {
        Self::configure_shared(
            history,
            current,
            settings,
            conditions,
            core::num::NonZeroU8::MIN,
        )
    }

    /// Commit the profile ceiling and its session divisor as one version.
    pub fn configure_shared(
        history: History,
        current: &NetworkPolicy,
        settings: NetworkSettings,
        conditions: NetworkConditions,
        budget_shares: core::num::NonZeroU8,
    ) -> Result<Option<Self>, DomainError> {
        Ok(current
            .configure_shared(settings, conditions, budget_shares)?
            .map(|next| Self::update(current, next, history)))
    }

    /// Only a full network withdrawal may use the emergency queue.
    /// This classifies intent, never proof that any peer disconnected.
    pub fn withdraws_network(&self) -> bool {
        self.next().settings() == NetworkSettings::CLOSED
            || self.next().conditions() != NetworkConditions::default()
    }

    /// Both profile and epoch must match the active store.
    pub fn history(&self) -> History {
        *self.write()
    }

    /// Check the entire snapshot in the writer transaction, including conditions.
    pub fn matches(&self, history: History, current: &NetworkPolicy) -> bool {
        self.history() == history && self.expected() == Some(current)
    }
}
