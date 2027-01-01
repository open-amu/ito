//! The same managed build ceiling drives the host's switches and rejects
//! unsupported requests before any part of the network policy changes.

use crate::{Driver, NetworkCapabilities};

/// Build information available before opening any profile. Actual network
/// eligibility also depends on the task, conditions and available sources.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct EngineInfo {
    /// Version of the managed engine package.
    pub engine_version: String,
    /// Transfer backends included in this build.
    pub backends: Vec<String>,
    /// All network capabilities accepted by the managed configuration.
    pub network: NetworkCapabilities,
}

/// Inspect this build without acquiring a profile, keys or network resources.
#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn info() -> EngineInfo {
    EngineInfo {
        engine_version: env!("CARGO_PKG_VERSION").into(),
        backends: vec!["libtorrent".into()],
        network: supported_network(),
    }
}

pub(crate) fn supported_network() -> NetworkCapabilities {
    use crate::NetworkCapability::{Listen, PortMapping, Utp};
    let discovery = Driver::discovery_capabilities();
    crate::NetworkCapability::ALL
        .into_iter()
        .filter(|&cap| discovery.contains(cap) || matches!(cap, Listen | Utp | PortMapping))
        .collect()
}
