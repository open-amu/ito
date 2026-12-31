//! Enter through a pinned listener. A mapping and the multicast socket
//! share its lifetime, but neither can widen its address or transport grant.

use super::{
    Libtorrent, ManagedWrite, Mode, NetworkAction, NetworkCapabilities, NetworkCapability, Result,
};
use crate::backend::{
    DriverError, ListenerConfig,
    listener::{GatewayReceipt, Listener},
};
use ito_domain::SourcePrivacy;
use ito_lt_sys::ListenerPolicy;
use ito_ports::network::PeerFamilies;
use std::{net::SocketAddrV4, num::NonZeroU16, time::Instant};

pub(super) fn extension(feature: NetworkCapability) -> bool {
    use NetworkCapability::*;
    matches!(
        feature,
        Listen | Utp | LocalNetwork | LocalDiscovery | PortMapping
    )
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Register one immutable interface. Replacing it requires revocation
    /// and another registration. Registration itself never binds a port.
    pub fn with_listener(mut self, config: ListenerConfig) -> Result<Self> {
        if !self.mode.tracked() || self.proxy.is_some() || self.listener.is_some() {
            return Err(DriverError::Unauthorized);
        }
        self.listener = Some(config);
        Ok(self)
    }

    pub(super) fn inbound_capabilities(&self, privacy: SourcePrivacy) -> NetworkCapabilities {
        use NetworkCapability::*;
        let base = match self.mode {
            Mode::Trackers(SourcePrivacy::Private) => Self::site_capabilities(),
            _ => self.public_capabilities(),
        };
        let Some(config) = self.listener.as_ref() else {
            return base;
        };
        NetworkCapability::ALL
            .into_iter()
            .filter(|&feature| match feature {
                Listen | Utp => true,
                Ipv6 => config.ipv6().is_some(),
                PortMapping => config.mapping_enabled(),
                LocalNetwork => config.prefix().is_some(),
                LocalDiscovery => config.prefix().is_some() && privacy == SourcePrivacy::Public,
                _ => base.contains(feature),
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

    pub(super) fn inspect(&mut self, actual: Option<ListenerPolicy>) -> Result<bool> {
        self.port = None;
        if actual != self.granted {
            return Err(DriverError::Native);
        }
        let Some(grant) = actual else {
            self.revoke()?;
            return Ok(false);
        };
        let result = self.resources.inspect(
            grant.endpoint,
            grant.utp.then_some(grant.endpoint.port()),
            Instant::now(),
        );

        let mapped = result?;
        self.port = NonZeroU16::new(mapped.map_or(grant.endpoint.port(), |pair| pair.tcp()));
        Ok(mapped.is_some())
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
