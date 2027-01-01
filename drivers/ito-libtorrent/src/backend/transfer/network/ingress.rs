//! Enter through a pinned listener. A mapping and the multicast socket
//! share its lifetime, but neither can widen its address or transport grant.

use super::{
    Libtorrent, ManagedWrite, Mode, NetworkAction, NetworkCapabilities, NetworkCapability, Result,
};
use crate::backend::{
    DriverError, ListenerConfig,
    listener::{GatewayReceipt, Listener, Proof},
};
use ito_domain::SourcePrivacy;
use ito_lt_sys::ListenerPolicy;
use ito_ports::network::{PeerFamilies, ProxyEndpoint};
use std::{net::SocketAddrV4, num::NonZeroU16, time::Instant};

pub(super) fn extension(feature: NetworkCapability) -> bool {
    use NetworkCapability::*;
    matches!(
        feature,
        Listen | Utp | LocalNetwork | LocalDiscovery | PortMapping
    )
}

impl<W: ManagedWrite> Libtorrent<W> {
    pub(super) fn inbound_capabilities(&self, privacy: SourcePrivacy) -> NetworkCapabilities {
        use NetworkCapability::*;
        let base = match self.mode {
            Mode::Trackers(SourcePrivacy::Private) => Self::site_capabilities(),
            _ => self.public_capabilities(),
        };
        NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| {
                base.contains(feature)
                    || (extension(feature)
                        && (feature != LocalDiscovery || privacy == SourcePrivacy::Public))
            })
            .collect()
    }
}

pub(super) fn policy(
    config: Option<&ListenerConfig>,
    action: &NetworkAction,
) -> Result<Option<ListenerPolicy>> {
    use NetworkCapability::*;
    let caps = action.settings().capabilities();
    if !caps.contains(Listen) {
        // With no binding the system may choose either permitted family.
        // A pinned IPv6-only registration never authorizes that IPv4 path.
        if caps != NetworkCapabilities::NONE
            && config.is_some_and(|c| {
                c.endpoint().is_ipv6() || (caps.contains(Ipv6) && c.ipv6().is_none())
            })
        {
            return Err(DriverError::Unauthorized);
        }
        return Ok(None);
    }
    let config = config.ok_or(DriverError::Unauthorized)?;
    config.authorize(action.settings(), action.context.privacy)?;
    let prefix = if caps.contains(LocalNetwork) {
        Some(config.prefix().ok_or(DriverError::Unauthorized)?)
    } else {
        None
    };
    Ok(Some(ListenerPolicy {
        endpoint: config.endpoint(),
        interface: config.interface(),
        additional_ipv6: config
            .ipv6()
            .filter(|_| config.endpoint().is_ipv4() && caps.contains(Ipv6)),
        prefix,
        utp: caps.contains(Utp),
        outbound_tcp: caps.contains(OutboundTcp),
    }))
}

#[derive(Default)]
pub(in crate::backend::transfer) struct Ingress {
    resources: Listener,
    granted: Option<ListenerPolicy>,
    next: Option<Instant>,
    port: Option<NonZeroU16>,
}

// Capability bits cannot distinguish two ports on the same interface
// or two SOCKS exits. Check the actual installation after measurement.
pub(super) fn same_endpoints(
    action: &NetworkAction,
    config: Option<&ListenerConfig>,
    measured: Option<ListenerPolicy>,
    registered: Option<ProxyEndpoint>,
    installed: Option<ProxyEndpoint>,
) -> bool {
    registered == installed
        && action
            .settings()
            .capabilities()
            .contains(NetworkCapability::Proxy)
            == registered.is_some()
        && policy(config, action).is_ok_and(|expected| expected == measured)
}

impl Ingress {
    pub(super) fn open(
        &mut self,
        config: &ListenerConfig,
        grant: ListenerPolicy,
        action: &NetworkAction,
        topic: [u8; 20],
    ) -> Result<()> {
        self.resources.activate(
            config,
            action.settings(),
            action.context.privacy,
            topic,
            grant.endpoint,
            grant.utp.then_some(grant.endpoint.port()),
        )?;
        self.granted = Some(grant);
        self.next = Some(Instant::now());
        Ok(())
    }

    pub(super) fn inspect(&mut self, actual: Option<ListenerPolicy>) -> Result<Proof> {
        self.port = None;
        if actual != self.granted {
            return Err(DriverError::Native);
        }
        let Some(grant) = actual else {
            self.revoke()?;
            return Ok(Proof::Verified);
        };
        let result = self.resources.inspect(
            grant.endpoint,
            grant.utp.then_some(grant.endpoint.port()),
            Instant::now(),
        );

        let proof = result?;
        self.port = match proof {
            Proof::Verified => NonZeroU16::new(grant.endpoint.port()),
            Proof::Mapped(ports) => NonZeroU16::new(ports.tcp()),
            Proof::Pending | Proof::Refused => None,
        };
        Ok(proof)
    }

    // Only use after a physical readback matched this exact grant.
    pub(super) fn families(&self, verified: ito_domain::NetworkSettings) -> PeerFamilies {
        match self.granted {
            Some(listener) if listener.endpoint.is_ipv6() => PeerFamilies::Ipv6,
            Some(listener) if listener.ipv6().is_some() => PeerFamilies::Dual,
            None if verified.capabilities().contains(NetworkCapability::Ipv6) => PeerFamilies::Dual,
            _ => PeerFamilies::Ipv4,
        }
    }

    // A successful readback enables exactly the bound endpoints. A
    // translated gateway port is not an address-family listener.
    pub(super) fn confirmed(&self) -> Option<ListenerPolicy> {
        self.port.and(self.granted)
    }

    pub(super) fn port(&self) -> Option<NonZeroU16> {
        self.port
    }

    pub(super) fn active(&self) -> bool {
        self.next.is_some()
    }

    pub(super) fn due(&mut self) -> bool {
        let now = Instant::now();
        if self.next.is_none_or(|next| now < next) {
            return false;
        }
        self.next = now.checked_add(std::time::Duration::from_millis(100));
        true
    }

    pub(super) fn discover(&mut self, topic: [u8; 20]) -> Result<Vec<SocketAddrV4>> {
        self.resources.discover(topic)
    }

    pub(super) fn inhibited(&self) -> bool {
        self.resources.inhibited()
    }

    pub(super) fn revoke(&mut self) -> Result<()> {
        self.retire()?.confirm()
    }

    pub(in crate::backend::transfer) fn retire(&mut self) -> Result<GatewayReceipt> {
        self.granted = None;
        self.port = None;
        let now = Instant::now();
        let result = self.resources.retire(now);
        self.next = matches!(result, Err(DriverError::Pending)).then_some(now);
        result
    }
}
