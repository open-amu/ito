//! Untrusted settings and the output of a single policy confirmation.

use super::invalid;
use crate::{
    NetworkCapabilities, NetworkConditions, NetworkLimits, NetworkSettings, NetworkSnapshot,
    NetworkVersion, ProfileId, StoreEpoch,
};

uniffi::checked_scalar!(NetworkVersion, u64, get, new, invalid());
uniffi::checked_scalar!(StoreEpoch, u64, get, new, invalid());

#[uniffi::remote(Record)]
struct NetworkConditions {
    metered: bool,
    low_battery: bool,
    paused: bool,
    switching: bool,
}

/// Host requests still require the profile's policy and driver checks.
#[derive(uniffi::Enum)]
pub enum NetworkInputs {
    /// No traffic or budget.
    Closed,
    /// One connection budget and independent optional payload limits.
    Open {
        /// Requested features, validated against known capability bits.
        capabilities: NetworkCapabilities,
        /// Maximum simultaneous connections. Omit for the profile default.
        connections: Option<u32>,
        /// Maximum incoming bytes per second. Omit for unlimited.
        download: Option<u32>,
        /// Maximum outgoing bytes per second. Omit for unlimited.
        upload: Option<u32>,
    },
}

uniffi::custom_type!(NetworkSettings, NetworkInputs, {
    remote,
    lower: |settings| match settings.limits() {
        None => NetworkInputs::Closed,
        Some(limits) => NetworkInputs::Open {
            capabilities: settings.capabilities(),
            connections: Some(limits.requested_connections()),
            download: limits.download(),
            upload: limits.upload(),
        },
    },
    try_lift: |input| match input {
        NetworkInputs::Closed => Ok(NetworkSettings::CLOSED),
        NetworkInputs::Open { capabilities, connections, download, upload } =>
            NetworkLimits::new(connections, download, upload)
                .and_then(|limits| NetworkSettings::new(capabilities, limits))
                .ok_or_else(|| invalid().into()),
    },
});

/// Confirmed policy at one point in time. Never accepted as authorization.
#[derive(uniffi::Record)]
pub struct NetworkReceipt {
    /// Profile owning the settings.
    pub profile: ProfileId,
    /// History in which the settings were confirmed.
    pub store_epoch: StoreEpoch,
    /// Policy order within the history.
    pub network_version: NetworkVersion,
    /// Requested profile totals before further restrictions.
    pub settings: NetworkSettings,
    /// Actual connection total if process handles reduced the request.
    /// Zero withholds every route. None means no handle reduction.
    pub handle_limit: Option<u32>,
    /// Simultaneous restrictions reported by the host.
    pub conditions: NetworkConditions,
    /// Divisor in this policy version.
    pub budget_shares: u8,
}

uniffi::custom_type!(NetworkSnapshot, NetworkReceipt, {
    remote,
    lower: |snapshot| NetworkReceipt {
        profile: snapshot.history().profile,
        store_epoch: snapshot.history().epoch,
        network_version: snapshot.policy().network_version(),
        settings: snapshot.policy().settings(),
        handle_limit: snapshot.policy().settings().limits().and_then(NetworkLimits::handle_limit),
        conditions: snapshot.policy().conditions(),
        budget_shares: snapshot.policy().budget_shares().get(),
    },
    try_lift: |_receipt| Err(invalid().into()),
});
