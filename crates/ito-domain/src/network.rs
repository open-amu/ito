//! A version orders the entire host policy, including temporary restrictions.
//! Replaying an unchanged configuration cannot grant another delivery.

mod capability;
mod constraints;
mod effective;
mod origin;
mod settings;
#[cfg(test)]
mod tests;

use crate::DomainError;
use core::num::{NonZeroU8, NonZeroU64};

pub use capability::{NetworkCapabilities, NetworkCapability};
pub use constraints::NetworkDenial;
pub use effective::{EffectiveNetwork, NetworkContext, SourcePrivacy};
pub use origin::PeerOrigin;
pub use settings::{NetworkLimits, NetworkSettings, TaskLimits};

/// Positive counter scoped to one profile history. Reaching the signed
/// persistence ceiling requires operator intervention, never a reset.
///
/// ```
/// use ito_domain::NetworkVersion;
/// assert!(NetworkVersion::new(u64::MAX).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::NetworkVersion;
/// assert!(NetworkVersion::new(u64::MAX).is_none());
/// let _ = NetworkVersion(core::num::NonZeroU64::MAX);
/// ```
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NetworkVersion(NonZeroU64);

impl NetworkVersion {
    /// Assigned only to the initial closed policy.
    pub const INITIAL: Self = Self(NonZeroU64::MIN);

    /// Reject zero and counters that cannot round-trip through storage.
    pub fn new(value: u64) -> Option<Self> {
        if value > i64::MAX as u64 {
            return None;
        }
        NonZeroU64::new(value).map(Self)
    }

    /// Stable number to correlate an absolute setting with its readback.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    fn next(self) -> Result<Self, DomainError> {
        self.get()
            .checked_add(1)
            .and_then(Self::new)
            .ok_or(DomainError::VersionExhausted)
    }
}

/// Independent environmental restrictions supplied by the host. They may
/// overlap and lifting one never cancels another.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetworkConditions {
    /// The current network is billed by usage.
    pub metered: bool,
    /// The device needs to conserve battery charge.
    pub low_battery: bool,
    /// The user has suspended all network activity.
    pub paused: bool,
    /// Old routes must close before the new network is evaluated.
    pub switching: bool,
}

/// Profile policy before per-execution checks. A new value has no effect
/// until the host commits it against the same history and prior snapshot.
///
/// ```
/// use ito_domain::NetworkPolicy;
/// let policy = NetworkPolicy::initial();
/// assert_eq!(policy.network_version().get(), 1);
/// ```
/// ```compile_fail
/// use ito_domain::NetworkPolicy;
/// let policy = NetworkPolicy::initial();
/// assert_eq!(policy.network_version().get(), 1);
/// let _ = NetworkPolicy { conditions: Default::default(), ..policy };
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPolicy {
    network_version: NetworkVersion,
    settings: NetworkSettings,
    conditions: NetworkConditions,
    budget_shares: NonZeroU8,
}

impl NetworkPolicy {
    /// New histories begin closed and have no inherited environment.
    pub fn initial() -> Self {
        Self {
            network_version: NetworkVersion::INITIAL,
            settings: NetworkSettings::CLOSED,
            conditions: NetworkConditions::default(),
            budget_shares: NonZeroU8::MIN,
        }
    }

    /// Rebuild a reachable policy. The first transition must change a
    /// setting or condition. Only a later transition can return to defaults.
    pub fn rebuild(
        network_version: NetworkVersion,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Option<Self> {
        Self::rebuild_shared(network_version, settings, conditions, NonZeroU8::MIN)
    }

    /// Restore the exact budget division. A closed policy always has one share.
    pub fn rebuild_shared(
        network_version: NetworkVersion,
        settings: NetworkSettings,
        conditions: NetworkConditions,
        budget_shares: NonZeroU8,
    ) -> Option<Self> {
        if settings == NetworkSettings::CLOSED && budget_shares != NonZeroU8::MIN {
            return None;
        }
        let initial =
            settings == NetworkSettings::CLOSED && conditions == NetworkConditions::default();
        match network_version.get() {
            1 if !initial => None,
            2 if initial => None,
            _ => Some(Self {
                network_version,
                settings,
                conditions,
                budget_shares,
            }),
        }
    }

    /// Advance once for an actual change. An exact replay returns no plan
    /// even at the counter ceiling. On exhaustion keep the previous policy.
    pub fn configure(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
    ) -> Result<Option<Self>, DomainError> {
        self.configure_shared(settings, conditions, NonZeroU8::MIN)
    }

    /// Divide the requested limits equally before applying the session ceiling.
    /// A share limits each grant. Aggregate admission still checks every grant.
    pub fn configure_shared(
        &self,
        settings: NetworkSettings,
        conditions: NetworkConditions,
        budget_shares: NonZeroU8,
    ) -> Result<Option<Self>, DomainError> {
        let budget_shares = if settings == NetworkSettings::CLOSED {
            NonZeroU8::MIN
        } else {
            budget_shares
        };
        if self.settings == settings
            && self.conditions == conditions
            && self.budget_shares == budget_shares
        {
            return Ok(None);
        }
        Ok(Some(Self {
            network_version: self.network_version.next()?,
            settings,
            conditions,
            budget_shares,
        }))
    }

    /// Host configuration order in the current history.
    pub const fn network_version(&self) -> NetworkVersion {
        self.network_version
    }

    /// Requested settings before narrowing by other constraints.
    pub const fn settings(&self) -> NetworkSettings {
        self.settings
    }

    /// Divisor for each connection and rate limit in this policy version.
    pub const fn budget_shares(&self) -> NonZeroU8 {
        self.budget_shares
    }

    /// Simultaneously active restrictions for this revision of the policy.
    pub const fn conditions(&self) -> NetworkConditions {
        self.conditions
    }
}
