//! Bind each issue or readback to an exact policy, task and publication
//! barrier. A committed assignment can be inspected but never sent again.

mod activation;
mod inspection;

use super::CommitPlan;
use crate::{
    delivery::DeliverySnapshot,
    network::{
        NetworkAction, NetworkInspection, NetworkPhase, NetworkRecord, NetworkSequence,
        NetworkStage, NetworkStatus, OtherBindings,
    },
    store::History,
};
use ito_domain::{Binding, DomainError, NetworkContext, NetworkPolicy, NetworkSettings};

/// The caller cannot replace the checked task or publication frontier.
///
/// ```
/// use ito_ports::network::SessionPlan;
/// fn sequence(plan: &SessionPlan) { let _ = plan.next().action.sequence; }
/// ```
/// ```compile_fail
/// use ito_ports::network::SessionPlan;
/// fn sequence(plan: &SessionPlan) { let _ = plan.next().action.sequence; }
/// fn replace(plan: &mut SessionPlan) { plan.write.settled = true; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionGuard {
    facts: DeliverySnapshot,
    last_issued: Option<NetworkSequence>,
    published: Option<NetworkSequence>,
    settled: bool,
}

impl CommitPlan<NetworkRecord, SessionGuard> {
    fn guarded(facts: &DeliverySnapshot, status: &NetworkStatus, next: NetworkRecord) -> Self {
        Self {
            expected: status.latest.clone(),
            next,
            write: SessionGuard {
                facts: facts.clone(),
                last_issued: status.last_issued,
                published: status.published,
                settled: status.settled,
            },
        }
    }

    /// Recheck inside the writer, including the whole predecessor, active
    /// storage history, recovery barrier, ownership and task revision.
    pub fn matches(
        &self,
        history: History,
        policy: &NetworkPolicy,
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
    ) -> bool {
        let action = &self.next.action;
        history == action.history
            && policy == &action.policy
            && facts == &self.write.facts
            && self.expected == status.latest
            && action.permitted(facts)
            && match self.next.phase {
                NetworkPhase::Pending => {
                    self.write.last_issued == status.last_issued
                        && self.write.published == status.published
                        && self.write.settled == status.settled
                        && match action.stage {
                            NetworkStage::HistoricalPreparation(_)
                            | NetworkStage::HistoricalActivation(..) => false,
                            NetworkStage::Prepare(_) => true,
                            NetworkStage::Activate(_) => {
                                status.other_bindings == OtherBindings::Confirmed
                            }
                        }
                }
                // The writer recomputes publication in this transaction.
                // No other binding can change this exact observation.
                NetworkPhase::Confirmed | NetworkPhase::Unverified => true,
            }
    }

    /// Plan an absolute replacement. An identical request, even after a lost
    /// send, can only be inspected. A checkpoint alone does not renew authority.
    pub fn issue(
        history: History,
        policy: &NetworkPolicy,
        facts: &DeliverySnapshot,
        binding: Binding,
        context: NetworkContext,
        status: &NetworkStatus,
    ) -> Result<Option<Self>, DomainError> {
        let task = &facts.task;
        let context = status.successor_context(history, binding, policy, context)?;
        if let Some(old) = &status.latest {
            let action = &old.action;
            if &action.policy == policy
                && action.context == context
                && task.control_version() == action.control_version
            {
                if !action.permitted(facts) {
                    return Err(DomainError::NotReady);
                }
                return Ok(None);
            }
        }
        let mut action = NetworkAction {
            stage: NetworkStage::Prepare(NetworkSettings::CLOSED),
            history,
            binding,
            sequence: status.next_sequence()?,
            revision: task.revision(),
            control_version: task.control_version(),
            transfer: facts.transfer.clone(),
            policy: policy.clone(),
            context,
        };
        if !action.permitted(facts) {
            return Err(DomainError::NotReady);
        }
        let overlap = status.overlap(&action);
        action.stage = NetworkStage::Prepare(overlap);
        Ok(Some(Self::pending(facts, status, action, overlap)))
    }

    /// Only proof of irrevocable closure lets a worker replace a lost send
    /// with the same requested authority and a strictly newer sequence.
    pub fn replace_fenced(
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
        inspection: &NetworkInspection,
    ) -> Result<Self, DomainError> {
        let NetworkInspection::Fenced(fenced) = inspection else {
            return Err(DomainError::NotReady);
        };
        if status.latest.as_ref().map(|record| &record.action) != Some(fenced)
            || Some(fenced.sequence) > status.last_issued
            || !fenced.permitted(facts)
        {
            return Err(DomainError::StaleExecution);
        }
        let action = NetworkAction {
            stage: NetworkStage::Prepare(NetworkSettings::CLOSED),
            sequence: status.next_sequence()?,
            revision: facts.task.revision(),
            ..fenced.clone()
        };
        Ok(Self::pending(
            facts,
            status,
            action,
            NetworkSettings::CLOSED,
        ))
    }

    fn pending(
        facts: &DeliverySnapshot,
        status: &NetworkStatus,
        action: NetworkAction,
        overlap: NetworkSettings,
    ) -> Self {
        Self::guarded(
            facts,
            status,
            NetworkRecord {
                action,
                overlap,
                phase: NetworkPhase::Pending,
            },
        )
    }
}
