//! Settings alone do not prove a listener has closed or that a forbidden
//! connection has gone away. Account for direction, protocol, origin and scope.

use super::NetworkAction;
use crate::session::DriverSession;
use ito_domain::{Binding, NetworkCapabilities, NetworkCapability, NetworkSettings};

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
    fn matches(self, settings: NetworkSettings) -> bool {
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

/// Owned observation taken after applying an absolute setting. The driver
/// obtains these values from the actual session, never its requested options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkReadback {
    /// Original action as known by the adapter.
    pub action: NetworkAction,
    /// Actual settings including the effective per-session limits.
    pub actual: NetworkSettings,
    /// A listener is bound on the approved interfaces.
    pub listening: bool,
    /// The authorized discovery path is running.
    pub dht_running: bool,
    /// A live port mapping belongs to this listener.
    pub port_mapping: bool,
    /// Resource counts by direction, transport, family, scope and source.
    pub connections: NetworkConnections,
}

impl NetworkReadback {
    /// Reject even a single residual peer after withdrawal, inconsistent
    /// resource counts, an unverified limit or a reply from another send.
    pub fn matches(&self, expected: &NetworkAction) -> bool {
        use NetworkCapability::*;
        let caps = self.actual.capabilities();
        let effective = expected.effective();
        self.action == *expected
            && (self.connections.direct == 0 || effective.explicit_peer_denial().is_none())
            && self.actual == expected.settings()
            && self.listening == caps.contains(Listen)
            && self.dht_running == caps.contains(Dht)
            && self.port_mapping == caps.contains(PortMapping)
            && self.connections.matches(self.actual)
    }
}

/// A query must distinguish a missing reply from proof that an old send
/// can never take effect. An empty peer list alone proves neither.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NetworkInspection {
    /// No conclusive answer. Only inspect this same action again.
    Pending,
    /// The driver reached the session but its physical invariants failed.
    /// Withdraw even a pending overlap and inhibit the local route.
    Inconsistent,
    /// Actual measurements for one identified action.
    Observed(NetworkReadback),
    /// The driver has closed this route and permanently rejected this
    /// sequence and all older sends for this exact binding and history.
    Fenced(NetworkAction),
}

impl From<Option<NetworkReadback>> for NetworkInspection {
    fn from(reply: Option<NetworkReadback>) -> Self {
        reply.map_or(Self::Pending, Self::Observed)
    }
}

/// One authenticated adapter. The host owns the driver. Applying an action
/// consumes the caller's only send right. No call waits for an alert.
pub trait NetworkDriver: DriverSession {
    /// Immutable registration ceiling. This is a local lookup like
    /// [DriverSession::session], with no native call or queue access.
    /// None means the instance cannot serve managed network actions.
    fn network_capabilities(&self) -> Option<NetworkCapabilities>;

    /// Restrict an opt-in registration to the source classes it can serve.
    /// A mismatch narrows the probe ceiling without changing the static build.
    fn accepts_network_source(&self, _privacy: ito_domain::SourcePrivacy) -> bool {
        true
    }

    /// Registration-specific prerequisites after applying host policy.
    /// This is a pure local lookup. Only reductions affect the final ceiling.
    /// A proxy-only worker must refuse a direct fallback.
    fn route_ceiling(&self, _settings: NetworkSettings) -> NetworkCapabilities {
        NetworkCapabilities::ALL
    }

    /// Sample whether this binding can currently open a route. The runtime
    /// holds the driver permit. No alert wait, connection or grant is allowed.
    /// Drivers with a local pause, shutdown or failure fence must report false
    /// until the owner is ready again. Recheck at application even after true.
    /// A driver with no such gate may rely on its registration ceiling.
    fn network_available(&self, _binding: Binding) -> bool {
        true
    }

    /// Install only [NetworkAction::settings]. Initial preparation must
    /// never use the final policy ceiling to open a route.
    /// Compare sequence numbers within the same history and binding only.
    /// Reject stale epochs and actions for any other lifetime. Withdraw old
    /// routes before installing narrower settings. Inspect even on success.
    fn apply_network(&self, action: &NetworkAction);

    /// Inspect without reapplying. Absence and timeouts are inconclusive.
    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection;

    /// Close the local gate and invalidate in-flight grants for this lifetime.
    /// This fail-safe is idempotent and cannot serve as proof of withdrawal.
    fn inhibit_network(&self, binding: Binding);
}
