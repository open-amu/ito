//! A transport grant belongs to one managed writer. The owner orders
//! native operations with control and always samples the actual session.

mod discovery;
mod measurement;
pub(super) use discovery::Discovery;
mod route;
mod tracker;
pub(super) use route::Route;

use super::{Libtorrent, Live, ManagedWrite, Result};
use crate::backend::{Owner, delivery::Mode};
use ito_domain::{Binding, NetworkCapabilities, NetworkCapability, NetworkSettings};
use ito_lt_sys::{TrackerPolicy, Transport};
use ito_ports::network::{NetworkAction, NetworkDriver, NetworkInspection};

impl<W: ManagedWrite> Libtorrent<W> {
    /// The managed metainfo path supports only the outgoing TCP switch
    /// and finite rates. Both address and port filters deny all candidates.
    /// A dedicated loopback fixture cannot join this policy path.
    pub fn transport_capabilities() -> NetworkCapabilities {
        [NetworkCapability::OutboundTcp].into()
    }
}

impl<W: ManagedWrite> NetworkDriver for Libtorrent<W> {
    fn network_capabilities(&self) -> Option<NetworkCapabilities> {
        match self.mode {
            Mode::Metainfo => Some(Self::transport_capabilities()),
            Mode::Trackers(privacy) if self.proxy.is_some() => {
                Some(Self::proxy_capabilities(privacy))
            }
            Mode::Trackers(ito_domain::SourcePrivacy::Private) => Some(Self::site_capabilities()),
            Mode::Trackers(_) if self.discovery.is_some() => Some(Self::discovery_capabilities()),
            Mode::Trackers(_) => Some(Self::tracker_capabilities()),
            Mode::Loopback => None,
        }
    }

    fn requires_proxy(&self) -> bool {
        self.proxy.is_some()
    }

    fn accepts_network_source(&self, privacy: ito_domain::SourcePrivacy) -> bool {
        self.mode.accepts(privacy)
    }

    fn network_available(&self, binding: Binding) -> bool {
        let mode = self.mode;
        mode != Mode::Loopback
            && self
                .call(move |owner| {
                    owner.allows_transport()
                        && owner.lifetime.access(binding).is_ok_and(|live| {
                            (!mode.tracked() || live.has_selection()) && live.can_open_transport()
                        })
                })
                .unwrap_or(false)
    }

    fn apply_network(&self, action: &NetworkAction) {
        if self.mode == Mode::Loopback {
            return;
        }
        let mode = self.mode;
        let action = action.clone();
        let discovery = self.discovery.clone();
        let proxy = self.proxy;
        let _ = self.call(move |owner| {
            let can_open = owner.allows_transport();
            if let Some(live) = owner.transport(&action) {
                live.install(action, can_open, mode, discovery.as_deref(), proxy);
            }
        });
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        if self.mode == Mode::Loopback {
            return NetworkInspection::Pending;
        }
        let mode = self.mode;
        let action = action.clone();
        self.call(move |owner| {
            let closing = owner.shutdown.fenced();
            let Some(live) = owner.transport(&action) else {
                return NetworkInspection::Pending;
            };
            let actual = live.measure(mode);
            let connections = actual
                .map(|(_, connections)| connections)
                .unwrap_or_default();
            live.route.inspect(
                action,
                actual.map(|(settings, _)| settings),
                closing,
                connections,
            )
        })
        .unwrap_or(NetworkInspection::Pending)
    }

    fn inhibit_network(&self, binding: Binding) {
        if self.mode == Mode::Loopback {
            return;
        }
        let _ = self.call(move |owner| {
            if let Ok(live) = owner.lifetime.access(binding) {
                // Inhibition never proves closure. Only inspection may do so.
                let _ = live.withdraw_transport();
            }
        });
    }
}

impl<W: ManagedWrite> Owner<W> {
    fn allows_transport(&self) -> bool {
        !self.shutdown.fenced() && !self.control.blocks_payload()
    }

    fn transport(&mut self, action: &NetworkAction) -> Option<&mut Live<W>> {
        if self.history != action.history {
            return None;
        }
        self.lifetime.access(action.binding).ok()
    }
}

impl<W: ManagedWrite> Live<W> {
    fn can_open_transport(&mut self) -> bool {
        self.discovery.available() && self.native.paused() == Ok(false)
    }

    fn install(
        &mut self,
        action: NetworkAction,
        can_open: bool,
        mode: Mode,
        discovery: Option<&crate::backend::DiscoveryConfig>,
        proxy: Option<ito_ports::network::ProxyEndpoint>,
    ) {
        if !self.route.newer(action.sequence) {
            return;
        }
        let settings = action.settings();
        let grant = if settings == NetworkSettings::CLOSED {
            Some(Transport::CLOSED)
        } else if can_open
            && (settings.capabilities().contains(NetworkCapability::Proxy) == proxy.is_some())
            && (discovery.is_some()
                || ![NetworkCapability::Dht, NetworkCapability::Pex]
                    .into_iter()
                    .any(|c| settings.capabilities().contains(c)))
            && self.permits_policy(mode, &action)
            && self.route.permits(&action)
            && self.can_open_transport()
            && self
                .measure(mode)
                .is_some_and(|(actual, _)| self.route.matches(actual))
        {
            settings.limits().and_then(|limits| {
                Transport::outbound_tcp(limits.connections(), limits.download(), limits.upload())
            })
        } else {
            None
        };
        // Consume the sequence even when native acceptance is uncertain.
        self.route.fence(action.sequence);
        self.proxy = proxy.filter(|_| settings != NetworkSettings::CLOSED);
        if let Some(transport) = grant
            && self.discovery.stop().is_ok()
            && self
                .configure(mode, transport, settings.capabilities())
                .is_ok()
            && self
                .discovery
                .activate(settings.capabilities(), discovery)
                .is_ok()
        {
            self.route.install(action);
        } else {
            let _ = self.withdraw_transport();
        }
    }

    pub(super) fn withdraw_transport(&mut self) -> Result<()> {
        let stopped = self.discovery.stop();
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
        capabilities: NetworkCapabilities,
    ) -> Result<()> {
        if mode.tracked() {
            self.native.configure_trackers(
                transport,
                TrackerPolicy {
                    listener: None,
                    multicast: false,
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
        } else {
            self.native.configure_transport(transport)?;
        }
        Ok(())
    }
}
