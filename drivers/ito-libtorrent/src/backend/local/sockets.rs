//! Bind the sender to the selected interface and restrict multicast to one
//! hop. The receiver has its own group membership and never sends replies.

#[cfg(all(test, target_os = "linux"))]
mod tests;

use super::{Ipv4Addr, SocketAddrV4};
use rustix::net::{self, AddressFamily, SocketType, sockopt};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 192, 152, 143);
const DESTINATION: SocketAddrV4 = SocketAddrV4::new(GROUP, 6771);

pub(super) struct Sockets {
    sender: UdpSocket,
    receiver: UdpSocket,
}

fn receive_address(local: Ipv4Addr) -> SocketAddrV4 {
    // Windows receives multicast on the local unicast binding. Unix can
    // bind directly to the group and exclude unicast to the service port.
    if cfg!(windows) {
        SocketAddrV4::new(local, DESTINATION.port())
    } else {
        DESTINATION
    }
}

impl Sockets {
    pub(super) fn open(local: Ipv4Addr) -> io::Result<Self> {
        // std initializes Winsock before any raw socket options are set.
        let sender = UdpSocket::bind((local, 0))?;
        sender.set_nonblocking(true)?;
        sender.set_multicast_ttl_v4(1)?;
        sender.set_multicast_loop_v4(true)?;
        sockopt::set_ip_multicast_if(&sender, &local)?;

        #[cfg(any(target_os = "linux", target_os = "android"))]
        let receiver = net::socket_with(
            AddressFamily::INET,
            SocketType::DGRAM,
            net::SocketFlags::CLOEXEC,
            None,
        )?;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let receiver = net::socket(AddressFamily::INET, SocketType::DGRAM, None)?;
        #[cfg(target_vendor = "apple")]
        rustix::io::fcntl_setfd(&receiver, rustix::io::FdFlags::CLOEXEC)?;
        sockopt::set_socket_reuseaddr(&receiver, true)?;
        #[cfg(target_vendor = "apple")]
        sockopt::set_socket_reuseport(&receiver, true)?;
        sockopt::set_socket_recv_buffer_size(&receiver, 64 << 10)?;
        let receiver = UdpSocket::from(receiver);
        // Another application can join this group on a VPN with the same
        // IPv4 prefix. Source filtering alone cannot distinguish that link.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        ito_lt_sys::restrict_multicast_v4(&receiver)?;
        net::bind(&receiver, &receive_address(local))?;
        receiver.set_nonblocking(true)?;
        receiver.join_multicast_v4(&GROUP, &local)?;
        Ok(Self { sender, receiver })
    }

    pub(super) fn verify(&self, local: Ipv4Addr) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        ito_lt_sys::verify_multicast_v4(&self.receiver)?;
        let sender = self.sender.local_addr()?;
        if sender.ip() != local
            || sender.port() < 1024
            || self.sender.multicast_ttl_v4()? != 1
            || sockopt::ip_multicast_if(&self.sender)? != local
            || self.receiver.local_addr()? != SocketAddr::V4(receive_address(local))
        {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        Ok(())
    }

    pub(super) fn send(&self, message: &[u8]) -> io::Result<()> {
        if self.sender.send_to(message, DESTINATION)? != message.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    pub(super) fn read(&self, buffer: &mut [u8]) -> io::Result<Option<(usize, SocketAddrV4)>> {
        match self.receiver.recv_from(buffer) {
            Ok((size, SocketAddr::V4(from))) => Ok(Some((size, from))),
            Ok((_, SocketAddr::V6(_))) => Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            // Windows reports truncation as a socket error. Never parse the prefix.
            #[cfg(windows)]
            Err(error)
                if error.raw_os_error() == Some(rustix::io::Errno::MSGSIZE.raw_os_error()) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn leave(self, local: Ipv4Addr) -> io::Result<()> {
        self.receiver.leave_multicast_v4(&GROUP, &local)
    }
}
