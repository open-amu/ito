//! Only an observed preparation can widen. A receipt for local closure
//! retires its sequence even when the original call never reached this owner.

use ito_domain::NetworkSettings;
use ito_ports::network::{NetworkAction, NetworkSequence, NetworkStage};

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

    pub(super) fn receipt(
        &mut self,
        expected: &NetworkAction,
        actual: NetworkSettings,
    ) -> Option<NetworkAction> {
        let Self::Installed { action, verified } = self else {
            return None;
        };
        if action.as_ref() == expected {
            *verified = action.settings() == actual;
        } else if expected.sequence <= action.sequence || actual == NetworkSettings::CLOSED {
            return None;
        }
        // A committed replacement may never have reached this owner.
        // Name the actual installation so the runtime can revoke it.
        Some(action.as_ref().clone())
    }

    pub(super) fn closed_through(&mut self, sequence: NetworkSequence) -> bool {
        if self.newer(sequence) {
            self.fence(sequence);
        }
        matches!(self, Self::Inhibited(last) if *last >= sequence)
    }
}
