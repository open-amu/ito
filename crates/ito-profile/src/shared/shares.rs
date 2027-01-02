//! Count only real bindings. A membership change proposes a divisor but
//! cannot replace the durable preparation and activation barrier.

use super::{Shared, ports};
use crate::{Binding, NetworkCapabilities, NetworkSettings, ProfileError, SESSIONS, StoreFailure};
use ito_domain::{NetworkPolicy, Session};
use ito_engine::network::budget_shares;
use std::{
    num::NonZeroU8,
    time::{Duration, Instant},
};

/// One position per live registration, at most eight. A worker withdraws
/// only on proof of closure. A clean join also releases its own entry.
/// The coordinator batches changes for one network review interval.
/// The entire set expires with this open, including on abandonment.
#[derive(Default)]
pub(crate) struct NetworkShares {
    members: Vec<(Binding, NetworkCapabilities)>,
    changed: Option<Instant>,
    // A refused selection can drop all temporary handles between
    // membership samples. Retain its peak through the whole batch.
    payloads: u32,
    ports: ports::ListenerPorts,
}

impl Shared {
    pub(crate) fn listener_port(&self, session: Session) -> Result<u16, ProfileError> {
        let first = match self.first_port {
            Some(first) => first,
            None => ports::default_first(self.store.history().profile)?,
        };
        let mut shares = self.configuring()?;
        self.check_admission()?;
        shares.ports.reserve(first, session)
    }
}

impl NetworkShares {
    pub(crate) fn enter(
        &mut self,
        binding: Binding,
        caps: NetworkCapabilities,
        now: Instant,
    ) -> Result<(), ProfileError> {
        if self.members.iter().any(|(current, _)| *current == binding) {
            return Ok(());
        }
        if self.members.len() >= usize::from(SESSIONS.get()) {
            return Err(StoreFailure::Busy.into());
        }
        self.members.push((binding, caps));
        self.changed.get_or_insert(now);
        Ok(())
    }

    pub(crate) fn leave(&mut self, binding: Binding, now: Instant) {
        if let Some(index) = self
            .members
            .iter()
            .position(|(current, _)| *current == binding)
        {
            self.members.remove(index);
            self.changed.get_or_insert(now);
        }
    }

    // A failed join or a different instance epoch gives no proof.
    pub(crate) fn joined(&mut self, session: Session) {
        self.ports.joined(session);
        if let Some(&(binding, _)) = self
            .members
            .iter()
            .find(|(b, _)| b.attempt.execution.session == session)
        {
            self.leave(binding, Instant::now());
        }
    }

    pub(crate) fn divisor(&self, settings: NetworkSettings) -> NonZeroU8 {
        budget_shares(settings, self.members.iter().map(|&(_, caps)| caps))
    }

    // Newcomers wait through the batch. Do not withdraw an older route
    // before the new divisor has actually committed. If the profile can
    // fund fewer routes, the activation transaction arbitrates the excess.
    pub(crate) fn admitted(&self, binding: Binding, policy: &NetworkPolicy) -> bool {
        let Some(index) = self
            .members
            .iter()
            .position(|(current, _)| *current == binding)
        else {
            return false;
        };
        let candidates = self.members[..=index].iter().map(|&(_, caps)| caps);
        let requested = policy.settings().capabilities();
        // A transport-only policy has no tracker reservation. Limit its
        // installed grants to the funded prefix even for a tiny budget.
        if !requested.uses_peer_budget() {
            return candidates
                .filter(|caps| caps.supports_route(requested))
                .count()
                <= usize::from(policy.budget_shares().get());
        }
        budget_shares(policy.settings(), candidates) <= policy.budget_shares()
    }

    pub(crate) fn account_payloads(&mut self, count: u32) -> u32 {
        self.payloads = self.payloads.max(count);
        self.payloads
    }

    pub(crate) fn changed(&mut self, now: Instant) {
        self.changed.get_or_insert(now);
    }

    pub(crate) fn wait(&self, now: Instant) -> Option<Duration> {
        self.changed
            .map(|at| Duration::from_secs(1).saturating_sub(now.saturating_duration_since(at)))
    }

    pub(crate) fn published(&mut self) {
        self.changed = None;
        self.payloads = 0;
    }
}
