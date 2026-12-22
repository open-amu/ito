//! The driver receives exactly one absolute setting per sequence. The
//! policy decision describes the destination, never a shortcut to install it.

use super::{NetworkAction, NetworkPhase, NetworkSequence, NetworkStatus, OtherBindings};
use ito_domain::NetworkSettings;

/// Physical authority for a single send, independent of the observation phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkStage {
    /// Only install the range that survived all intervening changes.
    Prepare(NetworkSettings),
    /// Install the complete decision after the named preparation passed
    /// the group barrier. This consumes a new, separate sequence.
    Activate(NetworkSequence),
}

impl NetworkAction {
    /// The sole settings the driver may apply or report for this sequence.
    pub fn settings(&self) -> NetworkSettings {
        match self.stage {
            NetworkStage::Prepare(range) => range,
            NetworkStage::Activate(_) => self.effective().settings(),
        }
    }

    /// A pure contraction already installed the whole decision in preparation.
    pub fn needs_activation(&self) -> bool {
        match self.stage {
            NetworkStage::Prepare(range) => range != self.effective().settings(),
            NetworkStage::Activate(_) => false,
        }
    }
}

impl NetworkStatus {
    /// All active participants verified the current policy. Publication
    /// alone never authorizes a driver call or proves a session still exists.
    pub fn covers(&self, action: &NetworkAction) -> bool {
        self.settled
            && self.other_bindings == OtherBindings::Confirmed
            && self.published == self.last_issued
            && self.published >= Some(action.sequence)
            && self.latest.as_ref().is_some_and(|record| {
                record.phase == NetworkPhase::Confirmed && record.action == *action
            })
    }
}
