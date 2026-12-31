//! Only an observed preparation can widen. A receipt for local closure
//! retires its sequence even when the original call never reached this owner.

use ito_domain::NetworkSettings;
use ito_ports::network::{
    NetworkAction, NetworkConnections, NetworkInspection, NetworkReadback, NetworkSequence,
    NetworkStage,
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(in crate::backend::transfer) enum Route {
    #[default]
    Vacant,
    Installed {
        action: Box<NetworkAction>,
        verified: bool,
    },
    Inhibited(NetworkSequence),
}

impl Route {
    pub(super) fn newer(&self, sequence: NetworkSequence) -> bool {
        match self {
            Self::Vacant => true,
            Self::Installed { action, .. } => sequence > action.sequence,
            Self::Inhibited(last) => sequence > *last,
        }
    }

    pub(super) fn permits(&self, next: &NetworkAction) -> bool {
        let Self::Installed { action, verified } = self else {
            return false;
        };
        if next.control_version != action.control_version
            || next.revision.get() < action.revision.get()
        {
            return false;
        }
        match next.stage {
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                false
            }
            NetworkStage::Prepare(range) => {
                let ceiling = next.effective().settings();
                action.settings().intersect(ceiling).intersect(range) == range
            }
            NetworkStage::Activate(parent) => {
                *verified
                    && parent == action.sequence
                    && action.needs_activation()
                    && next.policy == action.policy
                    && next.context == action.context
            }
        }
    }

    pub(in crate::backend::transfer) fn may_start(
        &self,
        version: ito_domain::ControlVersion,
    ) -> bool {
        let Self::Installed { action, .. } = self else {
            return false;
        };
        let caps = action.settings().capabilities();
        action.control_version == version
            && self.authorizes(action)
            && (caps.contains(ito_domain::NetworkCapability::HttpTracker)
                || caps.contains(ito_domain::NetworkCapability::Listen)
                || caps.contains(ito_domain::NetworkCapability::Dht)
                || caps.contains(ito_domain::NetworkCapability::Pex)
                || caps.contains(ito_domain::NetworkCapability::HttpsTracker)
                || caps.contains(ito_domain::NetworkCapability::UdpTracker))
    }

    pub(super) fn verified(&self) -> Option<&NetworkAction> {
        let Self::Installed { action, .. } = self else {
            return None;
        };
        self.authorizes(action).then_some(action)
    }

    pub(super) fn discovery(&self) -> Option<ito_domain::NetworkCapabilities> {
        use ito_domain::NetworkCapability::{Dht, Pex};
        let Self::Installed { action, .. } = self else {
            return None;
        };
        let caps = action.settings().capabilities();
        (self.authorizes(action)
            && (caps.contains(Dht)
                || caps.contains(Pex)
                || caps.contains(ito_domain::NetworkCapability::LocalDiscovery)))
        .then_some(caps)
    }

    pub(super) fn authorizes(&self, expected: &NetworkAction) -> bool {
        matches!(self, Self::Installed { action, verified: true }
            if action.as_ref() == expected && !action.needs_activation())
    }

    pub(super) fn matches(&self, actual: NetworkSettings) -> bool {
        matches!(self, Self::Installed { action, .. } if action.settings() == actual)
    }

    pub(super) fn install(&mut self, action: NetworkAction) {
        *self = Self::Installed {
            action: Box::new(action),
            verified: false,
        };
    }

    pub(super) fn fence(&mut self, sequence: NetworkSequence) {
        *self = Self::Inhibited(sequence);
    }

    pub(super) fn inhibit(&mut self) -> bool {
        match self {
            Self::Vacant => false,
            Self::Installed { action, .. } => {
                *self = Self::Inhibited(action.sequence);
                true
            }
            Self::Inhibited(_) => true,
        }
    }

    pub(super) fn inspect(
        &mut self,
        expected: NetworkAction,
        actual: Option<NetworkSettings>,
        closing: bool,
        connections: NetworkConnections,
    ) -> NetworkInspection {
        let (action, verified) = match self {
            Self::Installed { action, verified } => (action, verified),
            Self::Vacant | Self::Inhibited(_) => return self.inspect_fence(expected, actual),
        };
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
