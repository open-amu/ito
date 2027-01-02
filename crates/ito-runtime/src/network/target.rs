//! Snapshot the authority before gathering evidence. A delayed probe must
//! never acquire a newer sequence simply because it finished last.

use super::{Network, NetworkSnapshot};
use crate::WorkerError;
use ito_domain::{Binding, ControlVersion, NetworkCapabilities, NetworkContext};
use ito_ports::{
    network::{NetworkAction, NetworkSequence, NetworkSessionSnapshot, NetworkSessionStore},
    store::StoreFailure,
};

/// A bounded, caller-owned comparison token for one observation. Dropping it
/// has no side effects. Prepare another before sampling again after a conflict.
///
/// ```
/// use ito_runtime::NetworkTarget;
/// fn read(target: &NetworkTarget) { let _ = target.binding(); }
/// ```
/// ```compile_fail
/// use ito_runtime::NetworkTarget;
/// fn read(target: &NetworkTarget) { let _ = target.binding(); }
/// fn forget(target: &mut NetworkTarget) { target.previous = None; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkTarget {
    pub(super) expected: NetworkSnapshot,
    binding: Binding,
    control_version: ControlVersion,
    previous: Option<NetworkSequence>,
    can_open: bool,
    transfer: ito_ports::network::TransferSettings,
}

impl NetworkTarget {
    /// The only lifetime to which the next sample can belong.
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// Whether the sampled writer allows an opening attempt. A positive
    /// answer still requires policy approval and physical readback.
    pub fn can_open(&self) -> bool {
        self.can_open
    }

    /// Bind the limits for a route report to the same control version
    /// as the transfer. A later command needs a fresh observation.
    pub fn limits_for(
        &self,
        version: ControlVersion,
    ) -> Result<ito_domain::TaskLimits, StoreFailure> {
        if version != self.control_version {
            return Err(StoreFailure::StalePlan);
        }
        Ok(self.transfer.limits)
    }

    /// Apply the task's ceilings to this target's profile share.
    pub fn effective(&self, context: NetworkContext) -> ito_domain::EffectiveNetwork {
        self.expected
            .policy
            .evaluate(context)
            .limited_by(self.transfer.limits)
    }

    // A paused or frozen participant can still confirm a full withdrawal.
    // Never grant its requested transport while waiting for a physical resume.
    pub(super) fn constrain(&self, mut context: NetworkContext) -> NetworkContext {
        if !self.can_open {
            context.user = NetworkCapabilities::NONE;
        }
        context
    }

    pub(super) fn matches(&self, current: &NetworkSessionSnapshot) -> bool {
        self.control_version == current.facts.task.control_version()
            && self.transfer == current.facts.transfer
            && self.previous
                == current
                    .status
                    .latest
                    .as_ref()
                    .map(|row| row.action.sequence)
            && self.can_open == NetworkAction::can_open(&current.facts, self.binding)
    }
}

impl<S: NetworkSessionStore, R: ?Sized> Network<'_, S, R> {
    /// Obtain the current binding and action baseline before collecting source,
    /// driver and user evidence. A task checkpoint alone never expires a target.
    pub fn prepare(
        &self,
        expected: &NetworkSnapshot,
        binding: Binding,
    ) -> Result<NetworkTarget, WorkerError> {
        let _permit = self
            .scheduler
            .urgent(size_of::<NetworkTarget>() + size_of::<NetworkSessionSnapshot>())?;
        let current = self.session(expected, binding)?;
        Ok(NetworkTarget {
            expected: expected.clone(),
            binding,
            control_version: current.facts.task.control_version(),
            transfer: current.facts.transfer.clone(),
            previous: current
                .status
                .latest
                .as_ref()
                .map(|row| row.action.sequence),
            can_open: NetworkAction::can_open(&current.facts, binding),
        })
    }

    pub(super) fn session(
        &self,
        expected: &NetworkSnapshot,
        binding: Binding,
    ) -> Result<NetworkSessionSnapshot, WorkerError> {
        if expected.history != self.history {
            return Err(StoreFailure::WrongEpoch.into());
        }
        let current = self.store.session_snapshot(self.history, binding)?;
        if current.policy != expected.policy {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(current)
    }
}
