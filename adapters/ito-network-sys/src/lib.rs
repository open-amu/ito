//! Bounded interface and descriptor samples release native memory before
//! returning. No peer socket, listener, DNS request, packet, callback
//! or background work is involved.

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod darwin;
mod handles;
#[cfg(any(target_os = "linux", target_os = "android", test))]
mod linux;
#[cfg(test)]
mod tests;
#[cfg(unix)]
mod unix;
#[cfg(any(windows, test))]
mod windows;

pub use handles::free_handles;

use std::{fmt, io, net::IpAddr, num::NonZeroU32};

const MAX_RECORDS: usize = 4096;
const MAX_BYTES: usize = 1 << 20;

/// The observed assignments and next hops. Owns at most 4,096 entries
/// per table and no kernel resources. A later sample replaces it as a
/// whole. Neither a sample nor a matching index grants permission to bind.
#[derive(Default, Debug, Eq, PartialEq)]
pub struct NetworkSurvey {
    addresses: Vec<InterfaceAddress>,
    routes: Vec<DefaultRoute>,
}

/// An assignment retains its owner even if another interface has the
/// same address. The listener must revalidate ownership before use.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct InterfaceAddress {
    index: NonZeroU32,
    address: IpAddr,
    prefix: u8,
    up: bool,
}

impl fmt::Debug for InterfaceAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InterfaceAddress([redacted])")
    }
}

impl InterfaceAddress {
    /// OS interface index within the assigned family.
    pub fn index(self) -> NonZeroU32 {
        self.index
    }
    /// Local, numeric address. Do not log or persist it.
    pub fn address(self) -> IpAddr {
        self.address
    }
    /// Number of contiguous network bits, including zero for a default mask.
    pub fn prefix(self) -> u8 {
        self.prefix
    }
    /// The interface was up and no local flag ruled out the assignment.
    /// This does not establish connectivity.
    pub fn up(self) -> bool {
        self.up
    }
}

/// A system default route, including on-link routes with no gateway.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct DefaultRoute {
    index: NonZeroU32,
    gateway: IpAddr,
}

impl fmt::Debug for DefaultRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DefaultRoute([redacted])")
    }
}

impl DefaultRoute {
    /// Interface index for this route's address family.
    pub fn index(self) -> NonZeroU32 {
        self.index
    }
    /// Next hop, or the family's unspecified address for an on-link route.
    /// Never use this value as a mapping target without subnet verification.
    pub fn gateway(self) -> IpAddr {
        self.gateway
    }
}

impl NetworkSurvey {
    /// All assignments, including repeated owners and inactive interfaces.
    pub fn addresses(&self) -> &[InterfaceAddress] {
        &self.addresses
    }
    /// Candidate defaults, without assuming which route the OS will select.
    pub fn routes(&self) -> &[DefaultRoute] {
        &self.routes
    }

    fn address(&mut self, index: u32, address: IpAddr, prefix: u8, up: bool) -> io::Result<()> {
        if self.addresses.len() >= MAX_RECORDS || prefix > if address.is_ipv4() { 32 } else { 128 }
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.addresses.push(InterfaceAddress {
            index: NonZeroU32::new(index).ok_or(io::ErrorKind::InvalidData)?,
            address,
            prefix,
            up,
        });
        Ok(())
    }

    fn route(&mut self, index: u32, gateway: IpAddr) -> io::Result<()> {
        if self.routes.len() >= MAX_RECORDS {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.routes.push(DefaultRoute {
            index: NonZeroU32::new(index).ok_or(io::ErrorKind::InvalidData)?,
            gateway,
        });
        Ok(())
    }
}

/// Sample synchronously. Discard a failed or oversized observation and
/// try again at the next network review. Never reuse a prior mapping.
/// A sample owns no listeners and requires no shutdown or cancellation.
pub fn observe() -> io::Result<NetworkSurvey> {
    let mut survey = NetworkSurvey::default();
    #[cfg(windows)]
    windows::sample(&mut survey)?;
    #[cfg(unix)]
    unix::addresses(&mut survey)?;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    darwin::routes(&mut survey)?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    linux::routes(&mut survey)?;
    Ok(survey)
}
