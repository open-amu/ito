//! Numeric endpoints are canonical before crossing the ABI. No host byte
//! order, platform padding, IPv6 scope or flow label can alias a grant.

use super::NativeError;
use core::net::{IpAddr, SocketAddr};

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Endpoint {
    family: u32,
    address: [u8; 16],
    port: u32,
}

const _: () = {
    assert!(size_of::<Endpoint>() == 24);
    assert!(core::mem::offset_of!(Endpoint, address) == 4);
    assert!(core::mem::offset_of!(Endpoint, port) == 20);
};

impl Endpoint {
    pub(super) fn new(peer: SocketAddr) -> Result<Self, NativeError> {
        let mut address = [0; 16];
        let family = match peer {
            SocketAddr::V4(socket) => {
                address[..4].copy_from_slice(&socket.ip().octets());
                4
            }
            SocketAddr::V6(socket) if socket.scope_id() == 0 && socket.flowinfo() == 0 => {
                address = socket.ip().octets();
                6
            }
            SocketAddr::V6(_) => return Err(NativeError::Invalid),
        };
        Ok(Self {
            family,
            address,
            port: peer.port().into(),
        })
    }

    pub(super) fn decode(self) -> Result<SocketAddr, NativeError> {
        let port = u16::try_from(self.port).map_err(|_| NativeError::Protocol)?;
        let ip = match self.family {
            4 if self.address[4..] == [0; 12] => {
                let mut octets = [0; 4];
                octets.copy_from_slice(&self.address[..4]);
                IpAddr::from(octets)
            }
            6 => IpAddr::from(self.address),
            _ => return Err(NativeError::Protocol),
        };
        Ok(SocketAddr::new(ip, port))
    }
}

#[cfg(test)]
mod tests;
