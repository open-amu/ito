//! A verified task edit may keep an identical physical installation.
//! A failed installation consumes its sequence but cannot retain a dial right.

use super::{
    Live, ManagedWrite, Mode, NetworkAction, NetworkCapability, NetworkSettings, Result,
    TrackerPolicy, Transport, cooldown::Scope,
};
use crate::backend::{ListenerConfig, listener::GatewayReceipt};
use ito_ports::network::NetworkHold;
use std::time::Instant;

impl<W: ManagedWrite> Live<W> {
    // Lease renewal and withdrawal must progress without UI polling.
    pub(in crate::backend) fn listener_active(&self) -> bool {
        self.ingress.active()
    }

    pub(in crate::backend) fn advance_listener(&mut self) -> Result<()> {
        if self.ingress.due() {
            let result = self
                .native
                .inspect_route()
                .map_err(crate::DriverError::from)
                .and_then(|proof| self.inspect_listener(proof.policy.listener));
            if matches!(result, Err(error) if error != crate::DriverError::Pending) {
                self.cooldown.fail(Instant::now(), Scope::Transport);
                self.withdraw_transport()?;
            }
        }
        Ok(())
    }

    pub(super) fn transport_hold(
        &mut self,
        registered: Option<&ListenerConfig>,
    ) -> Option<NetworkHold> {
        // A failed renewal can start a cooldown and leave cleanup unconfirmed.
        // Expiry cannot reopen a listener whose retirement is irreversible.
        if self.ingress.inhibited() {
            return Some(NetworkHold::ListenerCleanupFailed);
        }
        if let Some(reason) = self.cooldown.hold(Instant::now(), registered) {
            return Some(reason);
        }
        match self.read_pause() {
            Ok(false) => None,
            Ok(true) => Some(NetworkHold::Control),
            Err(_) => Some(NetworkHold::Unavailable),
        }
    }

    pub(super) fn install(
        &mut self,
        action: NetworkAction,
        can_open: bool,
        mode: Mode,
        discovery: Option<(
            &crate::backend::DiscoveryConfig,
            ito_ports::sources::ContentId,
        )>,
        proxy: Option<ito_ports::network::ProxyEndpoint>,
        listener: Option<&ListenerConfig>,
    ) {
        if !self.route.newer(action.sequence) {
            return;
        }
        let settings = action.settings();
        let grant = if settings == NetworkSettings::CLOSED {
            // A conflicting preparation can only withdraw. Never let its
            // receipt become the parent of a new activation.
            self.route
                .accepts_preparation(&action)
                .then_some(Transport::CLOSED)
        } else if can_open
            && (settings.capabilities().contains(NetworkCapability::Proxy) == proxy.is_some())
            && (discovery.is_some()
                || ![NetworkCapability::Dht, NetworkCapability::Pex]
                    .into_iter()
                    .any(|c| settings.capabilities().contains(c)))
            && self.permits_policy(mode, &action)
            && self.route.permits(&action)
            && self.transport_hold(listener).is_none()
            && self
                .measure(mode)
                .is_ok_and(|(actual, _)| self.route.matches(actual))
        {
            settings.limits().and_then(|limits| {
                Transport::outbound_tcp(limits.connections(), limits.download(), limits.upload())
            })
        } else {
            None
        };
        // Only a full preparation proven continuous by Route::permits can
        // cross control versions without first closing the transport.
        let previous = self
            .route
            .verified()
            .filter(|old| old.control_version != action.control_version)
            .map(|old| old.sequence);
        // Consume the sequence even when native acceptance is uncertain.
        self.route.fence(action.sequence);
        if grant.is_some() && settings != NetworkSettings::CLOSED {
            if previous.is_some()
                && (!super::ingress::same_endpoints(
                    &action,
                    listener,
                    self.ingress.confirmed(),
                    proxy,
                    self.proxy,
                ) || self.discovery.unpublish().is_err()
                    // Withdrawing an advertised port can retire the shared
                    // DHT worker. Drop stale addresses before keeping offers.
                    || self.refresh_candidates().is_err())
            {
                let _ = self.withdraw_transport();
                return;
            }
            if self
                .apply_preference(action.transfer.first.clone())
                .is_err()
            {
                let _ = self.withdraw_transport();
                return;
            }
            if let Some(old) = previous {
                // Even a repeated native configuration withdraws all peers.
                // Keep the roster and the private slot. A fresh inspection
                // must still confirm the picker, transport and every lease.
                self.candidates.retain_offers(old, action.sequence);
                self.route.install(action, false);
                return;
            }
        }
        self.proxy = proxy.filter(|_| settings != NetworkSettings::CLOSED);
        let mut failure = grant
            .filter(|_| settings != NetworkSettings::CLOSED)
            .map(|_| Scope::Transport);
        if let Some(transport) = grant
            && self.restrict_discovery(settings.capabilities()).is_ok()
            && self
                .ingress
                .revoke()
                .inspect_err(|error| {
                    // A restriction may preserve listening. Deleting the old
                    // leases takes more than one turn even on a healthy route.
                    // Fence this attempt, then wait for withdrawal readback.
                    if *error == crate::DriverError::Pending {
                        failure = None;
                    }
                })
                .is_ok()
            && self
                .configure(mode, transport, &action, listener)
                .inspect_err(|_| {
                    if settings.capabilities().contains(NetworkCapability::Listen) {
                        failure = Some(Scope::Listener);
                    }
                })
                .is_ok()
            && self
                .discovery
                .activate(settings.capabilities(), discovery, listener)
                .is_ok()
        {
            if settings != NetworkSettings::CLOSED {
                self.candidates.install(mode, self.proxy);
            }
            // Always allow closure. Only an owner free of control holds
            // may use that closure later to choose a new endpoint.
            self.route
                .install(action, can_open && settings == NetworkSettings::CLOSED);
        } else {
            // Only back off a locally attempted opening. Never delay
            // withdrawal, or penalize a stale or unauthorized action.
            if let Some(scope) = failure {
                self.cooldown.fail(Instant::now(), scope);
            }
            let _ = self.withdraw_transport();
        }
    }

    pub(in crate::backend) fn withdraw_transport(&mut self) -> Result<()> {
        self.withdraw_local()?.confirm()
    }

    pub(in crate::backend::transfer) fn withdraw_local(&mut self) -> Result<GatewayReceipt> {
        let stopped = self
            .restrict_discovery(ito_domain::NetworkCapabilities::NONE)
            .and(self.ingress.retire());
        self.proxy = None;
        if self.route.inhibit() {
            self.native.configure_transport(Transport::CLOSED)?;
        }
        stopped
    }

    fn configure(
        &mut self,
        mode: Mode,
        transport: Transport,
        action: &NetworkAction,
        listener: Option<&ListenerConfig>,
    ) -> Result<()> {
        let capabilities = action.settings().capabilities();
        if mode.tracked() {
            let grant = super::ingress::policy(listener, action)?;
            self.native.configure_trackers(
                transport,
                TrackerPolicy {
                    listener: grant,
                    outbound_ipv6: grant.is_none()
                        && capabilities.contains(NetworkCapability::Ipv6),
                    multicast: capabilities.contains(NetworkCapability::LocalDiscovery),
                    http: capabilities.contains(NetworkCapability::HttpTracker),
                    udp: capabilities.contains(NetworkCapability::UdpTracker),
                    https: capabilities.contains(NetworkCapability::HttpsTracker),
                    dht: capabilities.contains(NetworkCapability::Dht),
                    pex: capabilities.contains(NetworkCapability::Pex),
                    proxy_port: self
                        .proxy
                        .and_then(|p| core::num::NonZeroU16::new(p.address().port())),
                },
            )?;
            if let Some(grant) = grant {
                let proof = self.native.inspect_route()?;
                if proof.policy.listener != Some(grant) {
                    return Err(crate::DriverError::Native);
                }
                let topic = if capabilities.contains(NetworkCapability::LocalDiscovery) {
                    self.native.tracker_identity()?.info_hash
                } else {
                    [0; 20]
                };
                self.ingress.open(
                    listener.ok_or(crate::DriverError::Unauthorized)?,
                    grant,
                    action,
                    topic,
                )?;
            }
        } else {
            self.native.configure_transport(transport)?;
        }
        Ok(())
    }
}
