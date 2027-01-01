//! Only an observed preparation can widen. A receipt for local closure
//! retires its sequence even when the original call never reached this owner.

use ito_domain::NetworkSettings;
use ito_ports::network::{NetworkAction, NetworkSequence, NetworkStage};

mod observation;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(in crate::backend::transfer) enum Route {
    #[default]
    Vacant,
    Installed {
        action: Box<NetworkAction>,
        verified: bool,
        replaceable: bool,
    },
    // Retain the last installed control facts, never the ability to
    // activate them. A withdrawal does not reset the control version.
    Inhibited(NetworkSequence, Option<Box<NetworkAction>>),
}

impl Route {
    pub(super) fn newer(&self, sequence: NetworkSequence) -> bool {
        match self {
            Self::Vacant => true,
            Self::Installed { action, .. } => sequence > action.sequence,
            Self::Inhibited(last, _) => sequence > *last,
        }
    }

    pub(super) fn accepts_preparation(&self, next: &NetworkAction) -> bool {
        match self {
            Self::Vacant | Self::Inhibited(_, None) => true,
            Self::Installed { action, .. } | Self::Inhibited(_, Some(action)) => {
                next.control_version.get() > action.control_version.get()
                    || (next.control_version == action.control_version
                        && next.transfer == action.transfer)
            }
        }
    }

    pub(super) fn permits(&self, next: &NetworkAction) -> bool {
        let Self::Installed {
            action,
            verified,
            replaceable,
        } = self
        else {
            return false;
        };
        if next.control_version != action.control_version {
            // The store may carry a published grant only through a run
            // of task settings edits. Its exact range must also have been
            // observed locally and granted in full for this preparation.
            return *verified
                && next.settings() == action.settings()
                && next.continuous_with(action);
        }
        if next.transfer != action.transfer || next.revision.get() < action.revision.get() {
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
                    && (action.settings() != NetworkSettings::CLOSED || *replaceable)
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

    pub(in crate::backend::transfer) fn authorizes(&self, expected: &NetworkAction) -> bool {
        matches!(self, Self::Installed { action, verified: true, .. }
            if action.as_ref() == expected && !action.needs_activation())
    }

    pub(super) fn allows_replacement(&self, expected: &NetworkAction) -> bool {
        matches!(
            self,
            Self::Installed {
                replaceable: true,
                ..
            }
        ) && self.authorizes(expected)
    }

    pub(super) fn retire_replacement(&mut self) {
        if let Self::Installed { replaceable, .. } = self {
            *replaceable = false;
        }
    }

    pub(super) fn matches(&self, actual: NetworkSettings) -> bool {
        matches!(self, Self::Installed { action, .. } if action.settings() == actual)
    }

    pub(super) fn install(&mut self, action: NetworkAction, replaceable: bool) {
        *self = Self::Installed {
            action: Box::new(action),
            verified: false,
            replaceable,
        };
    }

    pub(super) fn fence(&mut self, sequence: NetworkSequence) {
        let previous = match core::mem::take(self) {
            Self::Vacant => None,
            Self::Installed { action, .. } => Some(action),
            Self::Inhibited(_, previous) => previous,
        };
        *self = Self::Inhibited(sequence, previous);
    }

    pub(super) fn inhibit(&mut self) -> bool {
        match self {
            Self::Vacant => false,
            Self::Installed { action, .. } => {
                let sequence = action.sequence;
                self.fence(sequence);
                true
            }
            Self::Inhibited(..) => true,
        }
    }
}
