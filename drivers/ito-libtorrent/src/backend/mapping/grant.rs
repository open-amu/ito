//! A gateway cannot select the local interface, transport or listener.
//! The host supplies the verified address and interface on every poll.

use super::DriverError;
use ito_domain::{AddressScope, NetworkCapability, NetworkSettings};
use std::{net::Ipv4Addr, num::NonZeroU32};

/// A host-authorized IPv4 listener and its explicit RFC 1918 gateway.
/// Contains private addresses and deliberately omits Debug.
///
/// ```
/// use ito_libtorrent::mapping::MappingGrant;
/// use std::{net::Ipv4Addr, num::NonZeroU32};
/// let interface = NonZeroU32::MIN;
/// let grant = MappingGrant::new(Ipv4Addr::new(10,0,0,1),
///     Ipv4Addr::new(10,0,0,2), interface, 6881, None).expect("listener");
/// assert_eq!(grant.tcp(), 6881);
/// ```
/// ```compile_fail
/// use ito_libtorrent::mapping::MappingGrant;
/// use std::{net::Ipv4Addr, num::NonZeroU32};
/// let interface = NonZeroU32::MIN;
/// let grant = MappingGrant::new(Ipv4Addr::new(10,0,0,1),
///     Ipv4Addr::new(10,0,0,2), interface, 6881, None).expect("listener");
/// assert_eq!(grant.tcp(), 6881);
/// let _ = MappingGrant { tcp: 0, ..grant };
/// ```
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MappingGrant {
    gateway: Ipv4Addr,
    local: Ipv4Addr,
    interface: NonZeroU32,
    tcp: u16,
    udp: Option<u16>,
}

impl MappingGrant {
    /// Validate a concrete unicast source and non-system listener ports.
    /// The caller verifies ownership and exclusivity on this interface.
    pub fn new(
        gateway: Ipv4Addr,
        local: Ipv4Addr,
        interface: NonZeroU32,
        tcp: u16,
        udp: Option<u16>,
    ) -> Result<Self, DriverError> {
        if !gateway.is_private()
            || local == gateway
            || !matches!(
                AddressScope::classify(local.into()),
                AddressScope::Private | AddressScope::Global
            )
            || tcp < 1024
            || udp.is_some_and(|port| port < 1024)
        {
            return Err(DriverError::Invalid);
        }
        Ok(Self {
            gateway,
            local,
            interface,
            tcp,
            udp,
        })
    }

    /// Sole authorized destination for NAT-PMP requests.
    pub fn gateway(self) -> Ipv4Addr {
        self.gateway
    }
    /// Address read back from the listener on the granted interface.
    pub fn local(self) -> Ipv4Addr {
        self.local
    }
    /// Host-verified interface index. Changes retire the old mapping.
    pub fn interface(self) -> NonZeroU32 {
        self.interface
    }
    /// Internal TCP port. Never zero, including during deletion.
    pub fn tcp(self) -> u16 {
        self.tcp
    }
    /// Internal UDP port only when uTP has been authorized.
    pub fn udp(self) -> Option<u16> {
        self.udp
    }

    pub(super) fn authorize(self, settings: NetworkSettings) -> Result<(), DriverError> {
        use NetworkCapability::{Listen, PortMapping, Proxy, Utp};
        let caps = settings.capabilities();
        if !caps.contains(Listen)
            || !caps.contains(PortMapping)
            || caps.contains(Proxy)
            || caps.contains(Utp) != self.udp.is_some()
        {
            return Err(DriverError::Unauthorized);
        }
        Ok(())
    }
}
