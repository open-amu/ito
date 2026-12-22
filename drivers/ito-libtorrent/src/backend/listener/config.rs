//! Registration records a ceiling, never permission. No wildcard interface,
//! inferred gateway or advertised endpoint is accepted as configuration.

use super::{DriverError, LocalDiscovery, MappingGrant, Result};
use ito_domain::{AddressScope, NetworkCapability, NetworkSettings, SourcePrivacy};
use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4},
    num::NonZeroU32,
};

/// One host-verified listener. The host must re-register after an interface
/// change. The native bindings and each optional service need independent
/// authorization and readback before any endpoint can be published.
///
/// ```
/// use ito_libtorrent::ListenerConfig;
/// use std::{net::Ipv4Addr, num::NonZeroU32};
/// let local = Ipv4Addr::new(192,168,0,2);
/// let config = ListenerConfig::new(local, NonZeroU32::MIN, 6881).expect("interface");
/// assert_eq!(config.endpoint().port(), 6881);
/// ```
/// ```compile_fail
/// use ito_libtorrent::ListenerConfig;
/// use std::{net::Ipv4Addr, num::NonZeroU32};
/// let local = Ipv4Addr::new(192,168,0,2);
/// let config = ListenerConfig::new(local, NonZeroU32::MIN, 6881).expect("interface");
/// assert_eq!(config.endpoint().port(), 6881);
/// let _ = ListenerConfig { prefix: Some(0), ..config };
/// ```
#[derive(Clone)]
pub struct ListenerConfig {
    endpoint: SocketAddrV4,
    interface: NonZeroU32,
    ipv6: Option<Ipv6Addr>,
    prefix: Option<u8>,
    gateway: Option<Ipv4Addr>,
}

impl fmt::Debug for ListenerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ListenerConfig([redacted])")
    }
}

impl ListenerConfig {
    /// Reserve a concrete global or private IPv4 address and unprivileged port.
    pub fn new(local: Ipv4Addr, interface: NonZeroU32, port: u16) -> Result<Self> {
        if port < 1024
            || !matches!(
                AddressScope::classify(local.into()),
                AddressScope::Private | AddressScope::Global
            )
        {
            return Err(DriverError::Invalid);
        }
        Ok(Self {
            endpoint: SocketAddrV4::new(local, port),
            interface,
            ipv6: None,
            prefix: None,
            gateway: None,
        })
    }

    /// Register a second native address on the same interface and port.
    /// IPv4-mapped addresses cannot prove a distinct IPv6 listener.
    pub fn with_ipv6(mut self, ip: Ipv6Addr) -> Result<Self> {
        if self.ipv6.is_some()
            || ip.to_ipv4_mapped().is_some()
            || AddressScope::classify(ip.into()) != AddressScope::Global
        {
            return Err(DriverError::Invalid);
        }
        self.ipv6 = Some(ip);
        Ok(self)
    }

    /// Permit a future host grant to use this specific NAT-PMP gateway.
    pub fn with_mapping(mut self, gateway: Ipv4Addr) -> Result<Self> {
        if self.gateway.is_some() {
            return Err(DriverError::Invalid);
        }
        MappingGrant::new(
            gateway,
            *self.endpoint.ip(),
            self.interface,
            self.endpoint.port(),
            None,
        )?;
        self.gateway = Some(gateway);
        Ok(self)
    }

    /// Permit local discovery only on this wholly private, host-verified subnet.
    pub fn with_local_discovery(mut self, prefix: u8) -> Result<Self> {
        if self.prefix.is_some() {
            return Err(DriverError::Invalid);
        }
        LocalDiscovery::validate(*self.endpoint.ip(), prefix)?;
        self.prefix = Some(prefix);
        Ok(self)
    }

    /// Expected TCP address and port.
    pub fn endpoint(&self) -> SocketAddrV4 {
        self.endpoint
    }
    /// Interface index verified by the host.
    pub fn interface(&self) -> NonZeroU32 {
        self.interface
    }
    /// Optional expected IPv6 address.
    pub fn ipv6(&self) -> Option<Ipv6Addr> {
        self.ipv6
    }
    /// Optional private network prefix length.
    pub fn prefix(&self) -> Option<u8> {
        self.prefix
    }
    /// Whether a specific gateway is available for separate authorization.
    pub fn mapping_enabled(&self) -> bool {
        self.gateway.is_some()
    }

    pub(super) fn mapping(&self, udp: Option<u16>) -> Result<MappingGrant> {
        MappingGrant::new(
            self.gateway.ok_or(DriverError::Unauthorized)?,
            *self.endpoint.ip(),
            self.interface,
            self.endpoint.port(),
            udp,
        )
    }

    pub(in crate::backend) fn authorize(
        &self,
        settings: NetworkSettings,
        privacy: SourcePrivacy,
    ) -> Result<()> {
        use NetworkCapability::{Ipv6, Listen, LocalDiscovery, LocalNetwork, PortMapping, Proxy};
        let caps = settings.capabilities();
        if !caps.contains(Listen)
            || caps.contains(Proxy)
            || !matches!(privacy, SourcePrivacy::Public | SourcePrivacy::Private)
            || (caps.contains(Ipv6) && self.ipv6.is_none())
            || (caps.contains(PortMapping) && !self.mapping_enabled())
            || (caps.contains(LocalDiscovery)
                && (!caps.contains(LocalNetwork)
                    || self.prefix.is_none()
                    || privacy != SourcePrivacy::Public))
        {
            return Err(DriverError::Unauthorized);
        }
        Ok(())
    }
}
