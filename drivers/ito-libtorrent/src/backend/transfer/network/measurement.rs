//! Translate the physical observation without copying any permission or
//! counter from the target policy.

use super::{Live, ManagedWrite, Mode, Result};
use crate::{DriverError, backend::listener::Proof};
use ito_domain::{NetworkCapability, NetworkLimits, NetworkSettings};
use ito_lt_sys::{ListenerPolicy, TrackerPolicy};
use ito_ports::network::NetworkConnections;
use std::time::Instant;

impl<W: ManagedWrite> Live<W> {
    // The pump and a synchronous readback can each receive the first
    // refusal. Neither may certify a partially installed route.
    pub(super) fn inspect_listener(&mut self, actual: Option<ListenerPolicy>) -> Result<bool> {
        match self.ingress.inspect(actual)? {
            Proof::Verified => Ok(false),
            Proof::Mapped(_) => Ok(true),
            Proof::Pending => Err(DriverError::Pending),
            Proof::Refused => {
                self.cooldown
                    .fail(Instant::now(), super::cooldown::Scope::Mapping);
                self.withdraw_transport()?;
                // Wait for a subsequent physical inspection of the fence.
                Err(DriverError::Pending)
            }
        }
    }

    pub(super) fn measure(&mut self, mode: Mode) -> Result<(NetworkSettings, NetworkConnections)> {
        let actual = if mode.tracked() {
            self.native.inspect_route()?
        } else {
            ito_lt_sys::TrackerRoute {
                transport: self.native.inspect_transport()?,
                policy: TrackerPolicy::default(),
                http: 0,
                udp: 0,
                https: 0,
                dht: 0,
                pex: 0,
                counts: Default::default(),
            }
        };
        if actual.policy.proxy_port.map(|p| p.get()) != self.proxy.map(|p| p.address().port())
            || !self.discovery.matches(actual.policy.dht)
        {
            return Err(DriverError::Native);
        }
        if actual.transport.limits().is_some() && self.verify_preference().is_err() {
            let _ = self.withdraw_transport();
            return Err(DriverError::Native);
        }
        let mapped = self.inspect_listener(actual.policy.listener)?;
        translate(actual, mapped).ok_or(DriverError::Native)
    }
}

fn translate(
    actual: ito_lt_sys::TrackerRoute,
    mapped: bool,
) -> Option<(NetworkSettings, NetworkConnections)> {
    use NetworkCapability::{Dht, HttpTracker, HttpsTracker, OutboundTcp, Pex, UdpTracker};
    let listener = actual.policy.listener;
    let Some((connections, download, upload)) = actual.transport.limits() else {
        return Some((NetworkSettings::CLOSED, NetworkConnections::default()));
    };
    let capabilities = [
        listener
            .is_none_or(|s| s.outbound_tcp)
            .then_some(OutboundTcp),
        listener.map(|_| NetworkCapability::Listen),
        listener.filter(|s| s.utp).map(|_| NetworkCapability::Utp),
        (actual.policy.outbound_ipv6 || listener.and_then(|s| s.ipv6()).is_some())
            .then_some(NetworkCapability::Ipv6),
        listener
            .and_then(|s| s.prefix)
            .map(|_| NetworkCapability::LocalNetwork),
        actual
            .policy
            .multicast
            .then_some(NetworkCapability::LocalDiscovery),
        mapped.then_some(NetworkCapability::PortMapping),
        actual.policy.proxy_port.map(|_| NetworkCapability::Proxy),
        actual.policy.http.then_some(HttpTracker),
        actual.policy.udp.then_some(UdpTracker),
        actual.policy.https.then_some(HttpsTracker),
        actual.policy.dht.then_some(Dht),
        actual.policy.pex.then_some(Pex),
    ]
    .into_iter()
    .flatten()
    .collect();
    let settings = NetworkSettings::new(
        capabilities,
        NetworkLimits::new(Some(connections), download, upload)?,
    )?;
    let counts = actual.counts;
    let outgoing = actual
        .http
        .checked_add(actual.udp)?
        .checked_add(actual.https)?
        .checked_add(actual.dht)?
        .checked_add(actual.pex)?
        .checked_add(counts.multicast)?;
    Some((
        settings,
        NetworkConnections {
            tcp_out: outgoing.checked_sub(counts.utp_out)?,
            utp_out: counts.utp_out,
            utp_in: counts.utp_in,
            inbound: counts.inbound,
            tcp_in: counts.inbound.checked_sub(counts.utp_in)?,
            ipv4: outgoing
                .checked_add(counts.inbound)?
                .checked_sub(counts.ipv6)?,
            ipv6: counts.ipv6,
            local_network: counts.local,
            local_discovery: counts.multicast,
            http_tracker: actual.http,
            udp_tracker: actual.udp,
            https_tracker: actual.https,
            dht: actual.dht,
            pex: actual.pex,
            ..NetworkConnections::default()
        },
    ))
}
