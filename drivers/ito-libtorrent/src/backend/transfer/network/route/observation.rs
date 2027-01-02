//! Only an observation of this installation can verify it. A closed
//! sighting after a lost delivery also fences the unanswered send.

use super::{NetworkAction, NetworkSettings, Route};
use ito_ports::network::{NetworkConnections, NetworkInspection, NetworkReadback};

impl Route {
    pub(in crate::backend::transfer::network) fn inspect(
        &mut self,
        expected: NetworkAction,
        actual: Option<NetworkSettings>,
        closing: bool,
        connections: NetworkConnections,
    ) -> NetworkInspection {
        let (action, verified) = match self {
            Self::Installed {
                action, verified, ..
            } => (action, verified),
            Self::Vacant | Self::Inhibited(..) => return self.inspect_fence(expected, actual),
        };
        // A delayed query cannot verify a newer grant, but a fresh
        // physical contradiction still retires its publication rights.
        if actual != Some(action.settings())
            || (closing && action.settings() != NetworkSettings::CLOSED)
        {
            *verified = false;
        }
        // Only an installed grant can be waiting for the shutdown turn.
        // A withdrawn or unassigned route above must already be closed.
        if closing && expected.settings() != NetworkSettings::CLOSED {
            return NetworkInspection::Pending;
        }
        let Some(actual) = actual.filter(|value| !closing || *value == NetworkSettings::CLOSED)
        else {
            return NetworkInspection::Inconsistent;
        };
        if action.as_ref() == &expected {
            *verified = action.settings() == actual;
        } else if expected.sequence <= action.sequence {
            return NetworkInspection::Pending;
        } else if actual == NetworkSettings::CLOSED {
            return self.inspect_fence(expected, Some(actual));
        }
        // Name the actual installation if a replacement never reached us.
        NetworkInspection::Observed(NetworkReadback {
            action: action.as_ref().clone(),
            actual,
            listening: actual
                .capabilities()
                .contains(ito_domain::NetworkCapability::Listen),
            dht_authorized: actual
                .capabilities()
                .contains(ito_domain::NetworkCapability::Dht),
            port_mapping: actual
                .capabilities()
                .contains(ito_domain::NetworkCapability::PortMapping),
            connections,
        })
    }

    fn inspect_fence(
        &mut self,
        expected: NetworkAction,
        actual: Option<NetworkSettings>,
    ) -> NetworkInspection {
        // Retire late sends even on a vacant route. Inhibition must then
        // attempt physical withdrawal, never treat the owner as unused.
        if self.newer(expected.sequence) {
            self.fence(expected.sequence);
        }
        if actual == Some(NetworkSettings::CLOSED) {
            NetworkInspection::Fenced(expected)
        } else {
            NetworkInspection::Inconsistent
        }
    }
}
