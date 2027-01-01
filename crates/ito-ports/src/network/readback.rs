//! Settings alone do not prove a listener has closed or that a forbidden
//! connection has gone away. Account for direction, protocol, origin and scope.

mod connections;

use super::NetworkAction;
use crate::session::DriverSession;
pub use connections::NetworkConnections;
use ito_domain::{Binding, NetworkCapabilities, NetworkCapability, NetworkSettings};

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
    /// The physical driver and service agree on a live query permit.
    /// A permit does not assert that the UDP worker has bootstrapped.
    pub dht_authorized: bool,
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
            && expected.within_session_budget()
            && self.listening == caps.contains(Listen)
            && self.dht_authorized == caps.contains(Dht)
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

    /// Sample the reason to defer opening this binding under the driver
    /// permit. Do not wait for alerts, connect or issue grants here. Only
    /// drivers without local gates may rely on the default. Even after
    /// None, recheck all gates at application time.
    fn network_hold(&self, _binding: Binding) -> Option<super::NetworkHold> {
        None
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
