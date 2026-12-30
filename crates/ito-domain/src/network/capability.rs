//! Every capability has a stable wire bit independent of enum layout.
//! Unknown bits would hide unverified settings and must fail decoding.

/// One separately gated network feature. A route, protocol or address family
/// never confers authority to connect to any particular endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkCapability {
    /// Connect to a peer by TCP.
    OutboundTcp,
    /// Exchange peer traffic over uTP.
    Utp,
    /// Bind an incoming peer listener.
    Listen,
    /// Request a mapping for a verified listener.
    PortMapping,
    /// Announce to an HTTP tracker.
    HttpTracker,
    /// Announce to a UDP tracker.
    UdpTracker,
    /// Announce to an HTTPS tracker.
    HttpsTracker,
    /// Use the profile's discovery session.
    Dht,
    /// Exchange peer candidates over an established connection.
    Pex,
    /// Discover peers via local multicast.
    LocalDiscovery,
    /// Admit candidates in separately authorized local address ranges.
    LocalNetwork,
    /// Retrieve payload from a validated web seed.
    WebSeed,
    /// Require the same approved proxy for all permitted traffic.
    Proxy,
    /// Use the additional address family on a dual-stack network.
    Ipv6,
    /// Negotiate BitTorrent peer protocol encryption.
    PeerEncryption,
}

impl NetworkCapability {
    /// Traverse the full snapshot in stable bit order, including denials.
    pub const ALL: [Self; 15] = [
        Self::OutboundTcp,
        Self::Utp,
        Self::Listen,
        Self::PortMapping,
        Self::HttpTracker,
        Self::UdpTracker,
        Self::HttpsTracker,
        Self::Dht,
        Self::Pex,
        Self::LocalDiscovery,
        Self::LocalNetwork,
        Self::WebSeed,
        Self::Proxy,
        Self::Ipv6,
        Self::PeerEncryption,
    ];

    const fn mask(self) -> u32 {
        1 << self.slot()
    }

    pub(super) const fn slot(self) -> usize {
        match self {
            Self::OutboundTcp => 0,
            Self::Utp => 1,
            Self::Listen => 2,
            Self::PortMapping => 3,
            Self::HttpTracker => 4,
            Self::UdpTracker => 5,
            Self::HttpsTracker => 6,
            Self::Dht => 7,
            Self::Pex => 8,
            Self::LocalDiscovery => 9,
            Self::LocalNetwork => 10,
            Self::WebSeed => 11,
            Self::Proxy => 12,
            Self::Ipv6 => 13,
            Self::PeerEncryption => 14,
        }
    }
}

/// Canonical capability set. Insertion order and duplicates have no effect.
///
/// ```
/// use ito_domain::NetworkCapabilities;
/// assert!(NetworkCapabilities::from_bits(1 << 15).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::NetworkCapabilities;
/// assert!(NetworkCapabilities::from_bits(1 << 15).is_none());
/// let _ = NetworkCapabilities(1 << 15);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetworkCapabilities(u32);

impl NetworkCapabilities {
    /// No capability is allowed.
    pub const NONE: Self = Self(0);
    /// All known features. Only appropriate as a ceiling on an intersection.
    pub const ALL: Self = Self((1 << NetworkCapability::ALL.len()) - 1);

    /// Decode a complete set. Reject unexpected features even if they would
    /// be disabled by another constraint.
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::ALL.0 != 0 {
            return None;
        }
        Some(Self(bits))
    }

    /// Stable encoding for storage and readback.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Membership alone grants no network authority.
    pub const fn contains(self, feature: NetworkCapability) -> bool {
        self.0 & feature.mask() != 0
    }

    /// Whether this set can hold a listener or dial discovered peers. The
    /// managed divisor and activation transaction count the same routes.
    pub fn uses_peer_budget(self) -> bool {
        use NetworkCapability::*;
        self.contains(Listen)
            || (self.contains(OutboundTcp)
                && [
                    LocalDiscovery,
                    HttpTracker,
                    HttpsTracker,
                    Dht,
                    Pex,
                    UdpTracker,
                ]
                .into_iter()
                .any(|source| self.contains(source)))
    }

    /// A managed request for peer discovery cannot fall back to a bare
    /// transport. A host asking only for outbound transport still gets
    /// its finite TCP settings without acquiring any peers.
    pub fn supports_route(self, requested: Self) -> bool {
        let available = self.intersect(requested);
        if requested.uses_peer_budget() {
            return available.uses_peer_budget();
        }
        available.contains(NetworkCapability::OutboundTcp)
    }

    /// Retain only capabilities independently supported by both sources.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl<const N: usize> From<[NetworkCapability; N]> for NetworkCapabilities {
    fn from(features: [NetworkCapability; N]) -> Self {
        features.into_iter().collect()
    }
}

impl FromIterator<NetworkCapability> for NetworkCapabilities {
    fn from_iter<T: IntoIterator<Item = NetworkCapability>>(features: T) -> Self {
        Self(
            features
                .into_iter()
                .fold(0, |bits, feature| bits | feature.mask()),
        )
    }
}
