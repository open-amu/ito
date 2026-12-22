//! Revocation can be confirmed only if the same physical connections
//! satisfy the direction, protocol, origin, scope and budget totals.

use ito_domain::{NetworkCapability, NetworkSettings};

/// Physical connections, including in-flight attempts. The fixed counters
/// carry no endpoint, source credentials or unbounded peer list.
///
/// Count each outbound peer once using current evidence. On revocation
/// use [ito_domain::EffectiveNetwork::peer_origin] to choose a remaining
/// origin. With no eligible origin, disconnect before confirming. A web
/// seed must never be reclassified as a peer, even at a shared address.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NetworkConnections {
    /// TCP streams initiated locally, including web seeds.
    pub tcp_out: u32,
    /// TCP streams accepted on a listener.
    pub tcp_in: u32,
    /// uTP streams initiated locally.
    pub utp_out: u32,
    /// uTP streams accepted on a listener.
    pub utp_in: u32,
    /// IPv4 streams.
    pub ipv4: u32,
    /// IPv6 streams.
    pub ipv6: u32,
    /// Streams using separately authorized local address ranges across both families.
    pub local_network: u32,
    /// Web seeds are a subset of outbound TCP with their own authorization.
    pub web_seed: u32,
    /// Incoming handshakes, independent of any prior discovery.
    pub inbound: u32,
    /// Explicit candidates from the host or a magnet.
    pub direct: u32,
    /// Candidates returned by an HTTP tracker.
    pub http_tracker: u32,
    /// Candidates returned by an HTTPS tracker.
    pub https_tracker: u32,
    /// Candidates returned by a UDP tracker.
    pub udp_tracker: u32,
    /// Candidates from the discovery session.
    pub dht: u32,
    /// Candidates from peer exchange.
    pub pex: u32,
    /// Candidates discovered by local multicast.
    pub local_discovery: u32,
}

impl NetworkConnections {
    pub(super) fn matches(self, settings: NetworkSettings) -> bool {
        use NetworkCapability::*;
        let caps = settings.capabilities();
        let Some(tcp_peers) = self.tcp_out.checked_sub(self.web_seed) else {
            return false;
        };
        let constrained = [
            (tcp_peers, OutboundTcp),
            (self.web_seed, WebSeed),
            (self.local_network, LocalNetwork),
            (self.tcp_in, Listen),
            (self.utp_out, Utp),
            (self.utp_in, Utp),
            (self.ipv6, Ipv6),
            (self.http_tracker, HttpTracker),
            (self.https_tracker, HttpsTracker),
            (self.udp_tracker, UdpTracker),
            (self.dht, Dht),
            (self.pex, Pex),
            (self.local_discovery, LocalDiscovery),
        ];
        if constrained
            .into_iter()
            .any(|(count, feature)| count != 0 && !caps.contains(feature))
        {
            return false;
        }
        let inbound = u64::from(self.tcp_in) + u64::from(self.utp_in);
        let outbound = u64::from(self.tcp_out) + u64::from(self.utp_out);
        let sources: u64 = [
            self.web_seed,
            self.direct,
            self.http_tracker,
            self.https_tracker,
            self.udp_tracker,
            self.dht,
            self.pex,
            self.local_discovery,
        ]
        .into_iter()
        .map(u64::from)
        .sum();
        let total = inbound + outbound;
        inbound == u64::from(self.inbound)
            && outbound == sources
            && total == u64::from(self.ipv4) + u64::from(self.ipv6)
            && u64::from(self.local_network) <= total
            && total
                <= settings
                    .limits()
                    .map_or(0, |limit| u64::from(limit.connections()))
    }
}
