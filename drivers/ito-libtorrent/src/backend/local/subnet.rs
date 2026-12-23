//! Require a wholly private range. A host address is not authority for its
//! subnet identifier, broadcast address, or another interface's private peers.

use super::{DriverError, Ipv4Addr, Result, SocketAddrV4};
use ito_domain::AddressScope;

pub(super) struct Subnet {
    local: Ipv4Addr,
    prefix: u8,
}

impl Subnet {
    pub(super) fn new(local: Ipv4Addr, prefix: u8) -> Result<Self> {
        if !(1..=30).contains(&prefix) {
            return Err(DriverError::Invalid);
        }
        let subnet = Self { local, prefix };
        let (first, last) = subnet.bounds();
        if !(first < local && local < last)
            || [first, local, last]
                .into_iter()
                .any(|address| AddressScope::classify(address.into()) != AddressScope::Private)
        {
            return Err(DriverError::Unauthorized);
        }
        Ok(subnet)
    }

    fn bounds(&self) -> (Ipv4Addr, Ipv4Addr) {
        let host = u32::MAX >> self.prefix;
        let ip = self.local.to_bits();
        (
            Ipv4Addr::from_bits(ip & !host),
            Ipv4Addr::from_bits(ip | host),
        )
    }

    pub(super) fn local(&self) -> Ipv4Addr {
        self.local
    }

    pub(super) fn accepts(&self, peer: SocketAddrV4) -> bool {
        let (first, last) = self.bounds();
        let ip = *peer.ip();
        peer.port() >= 1024
            && ip != self.local
            && first < ip
            && ip < last
            && AddressScope::classify(ip.into()) == AddressScope::Private
    }
}
