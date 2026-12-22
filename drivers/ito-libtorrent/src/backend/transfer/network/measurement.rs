//! Translate the physical observation without copying any permission or
//! counter from the target policy.

use super::{Live, ManagedWrite, Mode};
use ito_domain::{NetworkCapability, NetworkLimits, NetworkSettings};
use ito_lt_sys::TrackerPolicy;
use ito_ports::network::NetworkConnections;

impl<W: ManagedWrite> Live<W> {
    pub(super) fn measure(&mut self, mode: Mode) -> Option<(NetworkSettings, NetworkConnections)> {
        use NetworkCapability::{HttpTracker, OutboundTcp, UdpTracker};
        let actual = if mode == Mode::Trackers {
            self.native.inspect_route().ok()?
        } else {
            ito_lt_sys::TrackerRoute {
                transport: self.native.inspect_transport().ok()?,
                policy: TrackerPolicy::default(),
                http: 0,
                udp: 0,
            }
        };
        let Some((connections, download, upload)) = actual.transport.limits() else {
            return Some((NetworkSettings::CLOSED, NetworkConnections::default()));
        };
        let capabilities = [
            Some(OutboundTcp),
            actual.policy.http.then_some(HttpTracker),
            actual.policy.udp.then_some(UdpTracker),
        ]
        .into_iter()
        .flatten()
        .collect();
        let settings = NetworkSettings::new(
            capabilities,
            NetworkLimits::new(connections, download, upload)?,
        )?;
        let tcp_out = actual.http.checked_add(actual.udp)?;
        Some((
            settings,
            NetworkConnections {
                tcp_out,
                ipv4: tcp_out,
                http_tracker: actual.http,
                udp_tracker: actual.udp,
                ..NetworkConnections::default()
            },
        ))
    }
}
