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
    /// A preparation under an earlier IPv6 or rate rule. Preserve the
    /// original overlap without making it eligible for activation.
    HistoricalPreparation(NetworkSettings),
    /// A recorded expansion under an earlier rule. Preserve the
    /// preparation and exact physical limits for inspection only.
    HistoricalActivation(NetworkSequence, NetworkSettings),
}

impl NetworkAction {
    /// The sole settings the driver may apply or report for this sequence.
    pub fn settings(&self) -> NetworkSettings {
        match self.stage {
            NetworkStage::Prepare(range)
            | NetworkStage::HistoricalPreparation(range)
            | NetworkStage::HistoricalActivation(_, range) => range,
            NetworkStage::Activate(_) => self.effective().settings(),
        }
    }

    /// Historical physical settings may be inspected and fenced, never issued
    /// again or used as confirmation of the current allocation.
    pub fn within_session_budget(&self) -> bool {
        match self.stage {
            NetworkStage::Prepare(range) => range.intersect(self.effective().settings()) == range,
            NetworkStage::Activate(_) => true,
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                false
            }
        }
    }

    /// A pure contraction already installed the whole decision in preparation.
    pub fn needs_activation(&self) -> bool {
        match self.stage {
            NetworkStage::Prepare(range) => range != self.effective().settings(),
            NetworkStage::Activate(_)
            | NetworkStage::HistoricalPreparation(_)
            | NetworkStage::HistoricalActivation(..) => false,
        }
    }
}

impl NetworkStatus {
    /// All active participants verified the current policy. Publication
    /// alone never authorizes a driver call or proves a session still exists.
    pub fn covers(&self, action: &NetworkAction) -> bool {
        self.settled
            && action.within_session_budget()
            && self.other_bindings == OtherBindings::Confirmed
            && self.published == self.last_issued
            && self.published >= Some(action.sequence)
            && self.latest.as_ref().is_some_and(|record| {
                record.phase == NetworkPhase::Confirmed && record.action == *action
            })
    }
}
