//! Physical prerequisites apply both to effective settings and to overlaps.
//! Two valid sets can rely on different transports and share no viable path.

use super::{NetworkCapabilities, NetworkCapability, NetworkConditions};

/// First unmet requirement for one capability. Re-evaluate after changing
/// the relevant input. These reasons contain no endpoints or credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkDenial {
    /// The profile has no request for this feature.
    NotRequested,
    /// Support is absent from the build manifest.
    Build,
    /// The selected driver version does not support this feature.
    Driver,
    /// No successful runtime probe supports this feature.
    Probe,
    /// The source offers no authorized path for this feature.
    Source,
    /// The execution has no valid output authorization.
    Output,
    /// User restrictions exclude this capability.
    User,
    /// Usage-based charges prevent network activity.
    Metered,
    /// Power conservation prevents network activity.
    LowBattery,
    /// The user suspended network activity globally.
    Paused,
    /// The host is withdrawing routes from the previous network.
    Switching,
    /// The required proxy cannot be used. Never retry over a direct route.
    ProxyUnavailable,
    /// The configured proxy cannot safely carry this traffic.
    ProxyRestriction,
    /// The source's privacy status forbids this path.
    Privacy,
    /// The required incoming listener is unavailable.
    RequiresListen,
    /// Local network permission is missing.
    RequiresLocalNetwork,
    /// No eligible transport can establish a peer connection.
    RequiresPeerTransport,
    /// No free descriptor remains for a peer after the host and file reserve.
    Handles,
}

impl NetworkConditions {
    pub(super) fn restriction(self) -> Option<NetworkDenial> {
        if self.switching {
            return Some(NetworkDenial::Switching);
        }
        if self.paused {
            return Some(NetworkDenial::Paused);
        }
        if self.low_battery {
            return Some(NetworkDenial::LowBattery);
        }
        self.metered.then_some(NetworkDenial::Metered)
    }
}

impl NetworkCapabilities {
    /// Use only surviving transports. Discovery can disclose the info hash
    /// even when none of the returned peers could be used.
    pub(super) fn prerequisite(self, feature: NetworkCapability) -> Option<NetworkDenial> {
        use NetworkCapability::*;
        use NetworkDenial::{
            ProxyRestriction, RequiresListen, RequiresLocalNetwork, RequiresPeerTransport,
        };

        let proxy = self.contains(Proxy);
        let listener = self.contains(Listen) && !proxy;
        let peer_transport = listener || self.contains(OutboundTcp);
        match feature {
            // Private addresses behind a proxy refer to the proxy's network.
            Listen | PortMapping | LocalDiscovery | LocalNetwork | Dht | Utp | UdpTracker
                if proxy =>
            {
                Some(ProxyRestriction)
            }
            // A mandatory proxy routes TCP or web seeds, and cannot
            // reserve a session budget when neither survives.
            Proxy if !peer_transport && !self.contains(WebSeed) => Some(RequiresPeerTransport),
            LocalDiscovery if !self.contains(LocalNetwork) => Some(RequiresLocalNetwork),
            Utp | PortMapping | LocalDiscovery if !listener => Some(RequiresListen),
            Ipv6 if !peer_transport || proxy => Some(RequiresListen),
            HttpTracker | UdpTracker | HttpsTracker | Dht | Pex | PeerEncryption
                if !peer_transport =>
            {
                Some(RequiresPeerTransport)
            }
            OutboundTcp | Utp | Listen | PortMapping | HttpTracker | UdpTracker | HttpsTracker
            | Dht | Pex | LocalDiscovery | LocalNetwork | WebSeed | Proxy | Ipv6
            | PeerEncryption => None,
        }
    }

    pub(super) fn viable(self) -> Self {
        NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| self.contains(feature) && self.prerequisite(feature).is_none())
            .collect()
    }
}
