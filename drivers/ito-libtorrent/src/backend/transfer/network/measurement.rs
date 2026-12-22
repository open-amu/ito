//! Translate the physical observation without copying any permission or
//! counter from the target policy.

use super::{Live, ManagedWrite, Mode};
use ito_domain::{NetworkCapability, NetworkLimits, NetworkSettings};
use ito_lt_sys::TrackerPolicy;
use ito_ports::network::NetworkConnections;

impl<W: ManagedWrite> Live<W> {
    pub(super) fn measure(&mut self, mode: Mode) -> Option<(NetworkSettings, NetworkConnections)> {
        use NetworkCapability::{Dht, HttpTracker, HttpsTracker, OutboundTcp, Pex, UdpTracker};
        let actual = if mode.tracked() {
            self.native.inspect_route().ok()?
        } else {
            ito_lt_sys::TrackerRoute {
                transport: self.native.inspect_transport().ok()?,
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
            return None;
        }
        let Some((connections, download, upload)) = actual.transport.limits() else {
            return Some((NetworkSettings::CLOSED, NetworkConnections::default()));
        };
        let capabilities = [
            Some(OutboundTcp),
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
            NetworkLimits::new(connections, download, upload)?,
        )?;
        let tcp_out = actual
            .http
            .checked_add(actual.udp)?
            .checked_add(actual.https)?
            .checked_add(actual.dht)?
            .checked_add(actual.pex)?;
        Some((
            settings,
            NetworkConnections {
                tcp_out,
                ipv4: tcp_out,
                http_tracker: actual.http,
                udp_tracker: actual.udp,
                https_tracker: actual.https,
                dht: actual.dht,
                pex: actual.pex,
                ..NetworkConnections::default()
            },
        ))
    }
}
