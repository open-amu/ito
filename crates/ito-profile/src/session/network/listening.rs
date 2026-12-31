//! Reconcile the listener on the same worker as its grant. A survey
//! chooses the next endpoint. Only a matching physical review publishes it.

use super::*;
use crate::Mapping;
use ito_libtorrent::ListenerConfig;
use ito_ports::network::{NetworkAction, NetworkHold, NetworkSessionStore};
use ito_runtime::NetworkSnapshot;

impl SessionWorker<'_> {
    pub(super) fn endpoint(
        &mut self,
        binding: Binding,
        requested: NetworkSettings,
    ) -> Result<Option<ListenerConfig>, ProfileError> {
        let caps = requested.capabilities();
        if !caps.contains(NetworkCapability::Listen) {
            self.network.listening = Listening::Off;
            return Ok(None);
        }
        if self
            .network
            .retry_listener
            .is_some_and(|at| Instant::now() < at)
        {
            self.network.listening = Listening::PortUnavailable;
            return Ok(None);
        }
        self.network.retry_listener = None;
        let port = self
            .shared
            .listener_port(binding.attempt.execution.session)?;
        let selected = ito_network_sys::observe().ok().and_then(|survey| {
            let ipv6 = caps.contains(NetworkCapability::Ipv6);
            let full = endpoint::select(
                &survey,
                port,
                ipv6,
                caps.contains(NetworkCapability::PortMapping),
            );
            // A quiet router should not tear down a healthy listener on
            // each review. A new address, gateway or opt-in can try again.
            if full.is_some() && full == self.network.refused_mapping {
                return endpoint::select(&survey, port, ipv6, false);
            }
            self.network.refused_mapping = None;
            full
        });
        self.network.listening = if selected.is_some() {
            Listening::Pending
        } else {
            Listening::Unavailable
        };
        Ok(selected)
    }

    pub(super) fn replace_endpoint(
        &mut self,
        policy: &NetworkSnapshot,
        task: &Task,
        binding: Binding,
        next: Option<ListenerConfig>,
    ) -> Result<DriveOutcome, ProfileError> {
        let shared = self.shared;
        let history = shared.store.history();
        let _edit = shared.exclusive(self.task_id)?;
        let snapshot = shared.store.session_snapshot(history, binding)?;
        let current = snapshot
            .status
            .latest
            .as_ref()
            .ok_or(StoreFailure::StalePlan)?;
        let proof = &current.action;
        if &snapshot.policy != policy.policy()
            || snapshot.facts.task.control_version() != task.control_version()
            || !NetworkAction::can_open(&snapshot.facts, binding)
            || !proof.permitted(&snapshot.facts)
            || proof.settings() != NetworkSettings::CLOSED
            || proof.needs_activation()
            || !snapshot.status.covers(proof)
            || shared.store.owner_scope(history, self.task_id)?.is_none()
            || shared.closing.load(Ordering::Acquire)
        {
            return Ok(DriveOutcome::Retry);
        }
        match self.driver.replace_listener(proof, next.clone()) {
            Ok(()) => {
                self.network.endpoint = next;
                self.network.announcements = Arc::default();
                Ok(DriveOutcome::More)
            }
            Err(DriverError::Pending) => Ok(DriveOutcome::Retry),
            Err(DriverError::Unauthorized) => {
                // An intervening control or an earlier choice may have
                // consumed the closure. Let the planner replace its fence.
                self.driver.inhibit_network(binding);
                Ok(DriveOutcome::Retry)
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl Route {
    pub(super) fn listener_review(
        &mut self,
        progress: NetworkProgress,
        requested: NetworkSettings,
    ) -> Result<bool, ProfileError> {
        match progress {
            NetworkProgress::Deferred(NetworkHold::MappingUnavailable(_)) => {
                // Only a physical closure can yield Deferred. Keep the
                // same writer, then replace its endpoint without NAT-PMP.
                let refused = self
                    .endpoint
                    .as_ref()
                    .filter(|c| c.mapping_enabled())
                    .ok_or(StoreFailure::InvalidPlan)?;
                self.refused_mapping = Some(refused.clone());
                return Ok(true);
            }
            NetworkProgress::Deferred(NetworkHold::ListenerUnavailable(delay)) => {
                let retry = Instant::now()
                    .checked_add(delay)
                    .ok_or(StoreFailure::OutOfRange)?;
                self.retry_listener = Some(retry);
                self.listening = Listening::PortUnavailable;
                return Ok(true);
            }
            NetworkProgress::Ready(settings)
                if settings.capabilities().contains(NetworkCapability::Listen) =>
            {
                // Ready requires readback of the exact bound address, port
                // and transports. This configuration is fixed until closure.
                let config = self.endpoint.as_ref().ok_or(StoreFailure::InvalidPlan)?;
                self.listening = Listening::Active {
                    port: config.endpoint().port(),
                    mapping: if settings
                        .capabilities()
                        .contains(NetworkCapability::PortMapping)
                    {
                        Mapping::Active
                    } else if !requested
                        .capabilities()
                        .contains(NetworkCapability::PortMapping)
                    {
                        Mapping::Off
                    } else if self.refused_mapping.is_some() {
                        Mapping::Failed
                    } else {
                        Mapping::Unavailable
                    },
                    utp: settings.capabilities().contains(NetworkCapability::Utp),
                };
            }
            NetworkProgress::Pending(_)
            | NetworkProgress::Prepared(_)
            | NetworkProgress::Restricted(_)
            | NetworkProgress::Ready(_)
            | NetworkProgress::Deferred(_) => {}
        }
        Ok(false)
    }
}
