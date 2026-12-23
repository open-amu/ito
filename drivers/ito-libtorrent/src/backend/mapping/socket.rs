//! Only the authorized local address may reach the designated NAT-PMP
//! endpoint. No wildcard binding, resolution or network discovery occurs.

use super::{DriverError, MappingGrant, NatPmp};
use ito_domain::NetworkSettings;
use std::{
    net::{SocketAddr, UdpSocket},
    num::NonZeroU32,
};

const GATEWAY_PORT: u16 = 5351;

impl NatPmp {
    /// Bind the authorized source address and connect to the explicit gateway.
    /// No request is sent until [Self::check]. For platforms requiring a
    /// device-bound route use [Self::on_socket] with a host-pinned socket.
    pub fn open(grant: MappingGrant, settings: NetworkSettings) -> Result<Self, DriverError> {
        grant.authorize(settings)?;
        let socket = UdpSocket::bind((grant.local(), 0)).map_err(|_| DriverError::Native)?;
        socket
            .set_nonblocking(true)
            .map_err(|_| DriverError::Native)?;
        socket
            .connect((grant.gateway(), GATEWAY_PORT))
            .map_err(|_| DriverError::Native)?;
        Self::on_socket(grant, settings, grant.interface(), socket)
    }

    /// Consume a dedicated connected socket. The host must verify its interface
    /// index and retain no duplicate. Both endpoints are checked before use.
    pub fn on_socket(
        grant: MappingGrant,
        settings: NetworkSettings,
        interface: NonZeroU32,
        socket: UdpSocket,
    ) -> Result<Self, DriverError> {
        grant.authorize(settings)?;
        let local = socket.local_addr().map_err(|_| DriverError::Native)?;
        let peer = socket.peer_addr().map_err(|_| DriverError::Native)?;
        if interface != grant.interface()
            || local.ip() != grant.local()
            || peer != SocketAddr::from((grant.gateway(), GATEWAY_PORT))
        {
            return Err(DriverError::Unauthorized);
        }
        socket
            .set_nonblocking(true)
            .map_err(|_| DriverError::Native)?;
        Self::attached(grant, socket)
    }
}
