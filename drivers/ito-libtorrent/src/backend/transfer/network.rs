//! A transport grant belongs to one managed writer. The owner orders
//! native operations with control and always samples the actual session.

mod route;
pub(super) use route::Route;

use super::{Libtorrent, Live, ManagedWrite, Result};
use crate::backend::Owner;
use ito_domain::{Binding, NetworkCapabilities, NetworkCapability, NetworkLimits, NetworkSettings};
use ito_lt_sys::Transport;
use ito_ports::network::{
    NetworkAction, NetworkConnections, NetworkDriver, NetworkInspection, NetworkReadback,
};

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
        self.managed_transport.then(Self::transport_capabilities)
    }

    fn apply_network(&self, action: &NetworkAction) {
        if !self.managed_transport {
            return;
        }
        let action = action.clone();
        let _ = self.call(move |owner| {
            let can_open = !owner.shutdown.fenced() && !owner.control.blocks_payload();
            if let Some(live) = owner.transport(&action) {
                live.install(action, can_open);
            }
        });
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        if !self.managed_transport {
            return NetworkInspection::Pending;
        }
        let action = action.clone();
        self.call(move |owner| {
            let closing = owner.shutdown.fenced();
            let Some(live) = owner.transport(&action) else {
                return NetworkInspection::Pending;
            };
            if closing && action.settings() != NetworkSettings::CLOSED {
                return NetworkInspection::Pending;
            }
            live.inspect_route(action)
        })
        .unwrap_or(NetworkInspection::Pending)
    }

    fn inhibit_network(&self, binding: Binding) {
        if !self.managed_transport {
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
    fn transport(&mut self, action: &NetworkAction) -> Option<&mut Live<W>> {
        if self.history != action.history {
            return None;
        }
        self.lifetime.access(action.binding).ok()
    }
}

impl<W: ManagedWrite> Live<W> {
    fn install(&mut self, action: NetworkAction, can_open: bool) {
        if !self.route.newer(action.sequence) {
            return;
        }
        let settings = action.settings();
        let grant = if settings == NetworkSettings::CLOSED {
            Some(Transport::CLOSED)
        } else if can_open
            && settings.capabilities() == Libtorrent::<W>::transport_capabilities()
            && self.route.permits(&action)
            && self.native.paused() == Ok(false)
            && self
                .measure()
                .is_some_and(|actual| self.route.matches(actual))
        {
            settings.limits().and_then(|limits| {
                Transport::outbound_tcp(limits.connections(), limits.download(), limits.upload())
            })
        } else {
            None
        };
        // Consume the sequence even when native acceptance is uncertain.
        self.route.fence(action.sequence);
        if let Some(transport) = grant
            && self.native.configure_transport(transport).is_ok()
        {
            self.route.install(action);
        } else {
            let _ = self.withdraw_transport();
        }
    }

    pub(super) fn withdraw_transport(&mut self) -> Result<()> {
        if self.route.inhibit() {
            self.native.configure_transport(Transport::CLOSED)?;
        }
        Ok(())
    }

    fn measure(&mut self) -> Option<NetworkSettings> {
        let actual = self.native.inspect_transport().ok()?;
        let Some((connections, download, upload)) = actual.limits() else {
            return Some(NetworkSettings::CLOSED);
        };
        NetworkSettings::new(
            Libtorrent::<W>::transport_capabilities(),
            NetworkLimits::new(connections, download, upload)?,
        )
    }

    fn inspect_route(&mut self, action: NetworkAction) -> NetworkInspection {
        let Some(actual) = self.measure() else {
            return NetworkInspection::Inconsistent;
        };
        if let Some(action) = self.route.receipt(&action, actual) {
            // ABI 10 rejects the entire measurement unless there are no
            // sockets, mappings, discovery service or connected/pending peers.
            return NetworkInspection::Observed(NetworkReadback {
                action,
                actual,
                listening: false,
                dht_running: false,
                port_mapping: false,
                connections: NetworkConnections::default(),
            });
        }
        if actual == NetworkSettings::CLOSED && self.route.closed_through(action.sequence) {
            return NetworkInspection::Fenced(action);
        }
        // The owner is serial. An older open setting on a query for a
        // newer send cannot be acknowledged as pending indefinitely.
        if self.route.newer(action.sequence) {
            return NetworkInspection::Inconsistent;
        }
        NetworkInspection::Pending
    }
}
