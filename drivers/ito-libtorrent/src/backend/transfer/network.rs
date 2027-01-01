//! A transport grant belongs to one managed writer. The owner orders
//! native operations with control and always samples the actual session.

mod candidates;
mod cooldown;
mod discovery;
mod ingress;
mod install;
mod measurement;
mod preference;
mod replacement;
mod route;
mod tracker;

pub(super) use candidates::PublicCandidates;
pub(super) use cooldown::Cooldown;
pub(super) use discovery::Discovery;
pub(super) use ingress::Ingress;
pub(super) use route::Route;
pub(super) use tracker::PrivateTracker;

use super::{Libtorrent, Live, ManagedWrite, Result};
use crate::backend::{Owner, delivery::Mode};
use ito_domain::{Binding, NetworkCapabilities, NetworkCapability, NetworkSettings};
use ito_lt_sys::{TrackerPolicy, Transport};
use ito_ports::network::{NetworkAction, NetworkDriver, NetworkHold, NetworkInspection};

impl<W: ManagedWrite> Libtorrent<W> {
    fn public_capabilities(&self) -> NetworkCapabilities {
        self.discovery
            .as_ref()
            .map_or_else(Self::tracker_capabilities, |d| d.capabilities())
    }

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
            Mode::Trackers(privacy) => Some(self.inbound_capabilities(privacy)),
            Mode::Loopback => None,
        }
    }

    fn route_ceiling(&self, settings: NetworkSettings) -> NetworkCapabilities {
        use NetworkCapability::{Listen, LocalNetwork, Proxy};
        let caps = settings.capabilities();
        if self.proxy.is_some() && !caps.contains(Proxy) {
            return NetworkCapabilities::NONE;
        }
        let current = self.listener.current();
        let listener = current.as_ref();
        let ipv6 = caps.contains(NetworkCapability::Ipv6);
        let only_v6 = listener.is_some_and(|l| l.endpoint().is_ipv6());
        // A pinned IPv6-only endpoint excludes the system's IPv4 dial path.
        if only_v6 && !(ipv6 && caps.contains(Listen)) {
            return NetworkCapabilities::NONE;
        }
        NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| match feature {
                Listen | NetworkCapability::Utp => listener.is_some(),
                NetworkCapability::Ipv6 => listener.is_none_or(|l| l.ipv6().is_some()),
                NetworkCapability::PortMapping => listener.is_some_and(|l| l.mapping_enabled()),
                LocalNetwork | NetworkCapability::LocalDiscovery => {
                    caps.contains(Listen) && listener.is_some_and(|l| l.prefix().is_some())
                }
                NetworkCapability::UdpTracker => !only_v6,
                NetworkCapability::Dht => self.discovery.as_ref().is_some_and(|d| {
                    d.supports(listener, discovery::v6_table(caps, listener.is_some()))
                }),
                _ => true,
            })
            .collect()
    }

    fn accepts_network_source(&self, privacy: ito_domain::SourcePrivacy) -> bool {
        self.mode.accepts(privacy)
    }

    fn network_hold(&self, binding: Binding) -> Option<NetworkHold> {
        let mode = self.mode;
        let listener = self.listener.clone();
        self.call(move |owner| {
            if owner.shutdown.fenced() {
                return Some(NetworkHold::Shutdown);
            }
            if owner.control.blocks_payload() {
                return Some(NetworkHold::Control);
            }
            let Ok(live) = owner.lifetime.access(binding) else {
                return Some(NetworkHold::Unavailable);
            };
            if mode == Mode::Loopback {
                return Some(NetworkHold::Unavailable);
            }
            if mode.tracked() && !live.has_selection() {
                return Some(NetworkHold::Selection);
            }
            live.transport_hold(listener.current().as_ref())
        })
        .unwrap_or(Some(NetworkHold::Unavailable))
    }

    fn apply_network(&self, action: &NetworkAction) {
        if self.mode == Mode::Loopback || !action.within_session_budget() {
            return;
        }
        let mode = self.mode;
        let action = action.clone();
        let discovery = self.discovery.clone();
        let identity = self.content_id;
        let proxy = self.proxy;
        let listener = self.listener.clone();
        let _ = self.call(move |owner| {
            let can_open = owner.allows_transport();
            if let Some(live) = owner.transport(&action) {
                live.install(
                    action,
                    can_open,
                    mode,
                    discovery.as_deref().zip(identity),
                    proxy,
                    listener.current().as_ref(),
                );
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
            let actual = match live.measure(mode) {
                Ok(observation) => Some(observation),
                Err(crate::DriverError::Pending) => return NetworkInspection::Pending,
                Err(_) => None,
            };
            let connections = actual
                .map(|(_, connections)| connections)
                .unwrap_or_default();
            let inspection = live.route.inspect(
                action,
                actual.map(|(settings, _)| settings),
                closing,
                connections,
            );
            if live.route.verified().is_none() && live.discovery.unpublish().is_err() {
                return NetworkInspection::Inconsistent;
            }
            inspection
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
