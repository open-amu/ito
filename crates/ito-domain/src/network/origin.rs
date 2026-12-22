//! A peer may have several independently verified origins. Classify it
//! once using the routes that are still authorized at observation time.

use super::{EffectiveNetwork, NetworkCapability, NetworkSettings};

/// Evidence for an outbound peer endpoint. Inbound handshakes and web seeds
/// are separate resource classes and cannot be reattributed to discovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerOrigin {
    /// An HTTPS tracker returned this endpoint.
    HttpsTracker,
    /// An HTTP tracker returned this endpoint.
    HttpTracker,
    /// A UDP tracker returned this endpoint.
    UdpTracker,
    /// The discovery session returned this endpoint.
    Dht,
    /// Another peer reported this endpoint via peer exchange.
    Pex,
    /// Local multicast discovery reported this endpoint.
    LocalDiscovery,
    /// A magnet or an explicit host entry named this peer.
    Explicit,
}

impl PeerOrigin {
    fn eligible(self, effective: &EffectiveNetwork, applied: NetworkSettings) -> bool {
        let feature = match self {
            Self::HttpsTracker => NetworkCapability::HttpsTracker,
            Self::HttpTracker => NetworkCapability::HttpTracker,
            Self::UdpTracker => NetworkCapability::UdpTracker,
            Self::Dht => NetworkCapability::Dht,
            Self::Pex => NetworkCapability::Pex,
            Self::LocalDiscovery => NetworkCapability::LocalDiscovery,
            Self::Explicit => return effective.explicit_peer_denial().is_none(),
        };
        applied.capabilities().contains(feature)
    }
}

impl EffectiveNetwork {
    /// Choose one surviving origin independently of arrival order. Prefer
    /// trackers, then DHT, exchange, multicast and finally explicit entries.
    /// Supply only current evidence for this peer and the applied settings.
    /// On `None` disconnect the peer before confirming. Endpoint and transport
    /// checks remain mandatory even when a source survives.
    pub fn peer_origin(
        &self,
        candidates: &[PeerOrigin],
        applied: NetworkSettings,
    ) -> Option<PeerOrigin> {
        use PeerOrigin::*;

        let routes = self.settings().intersect(applied);
        let caps = routes.capabilities();
        if !caps.contains(NetworkCapability::OutboundTcp) && !caps.contains(NetworkCapability::Utp)
        {
            return None;
        }
        [
            HttpsTracker,
            HttpTracker,
            UdpTracker,
            Dht,
            Pex,
            LocalDiscovery,
            Explicit,
        ]
        .into_iter()
        .find(|origin| candidates.contains(origin) && origin.eligible(self, routes))
    }
}
