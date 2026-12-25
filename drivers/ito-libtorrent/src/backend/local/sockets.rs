//! Bind the sender to the selected interface and restrict multicast to one
//! hop. The receiver has its own group membership and never sends replies.

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, windows))]
mod windows;

use super::{Ipv4Addr, SocketAddrV4};
use rustix::net::sockopt;
#[cfg(not(windows))]
use rustix::net::{self, AddressFamily, SocketType};
#[cfg(not(windows))]
use std::net::SocketAddr;
use std::{io, net::UdpSocket};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 192, 152, 143);
const DESTINATION: SocketAddrV4 = SocketAddrV4::new(GROUP, 6771);

/// One nonblocking sender and one shared-port receiver per grant. Leave
/// synchronously at retirement. Dropping either socket closes its handle.
pub(super) struct Sockets {
    sender: UdpSocket,
    #[cfg(not(windows))]
    receiver: UdpSocket,
    #[cfg(windows)]
    receiver: ito_lt_sys::MulticastV4,
}

impl Sockets {
    pub(super) fn open(
        local: Ipv4Addr,
        #[cfg(windows)] interface: std::num::NonZeroU32,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        if ito_lt_sys::MulticastV4::resolve(local)? != interface {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        // std initializes Winsock before any raw socket options are set.
        let sender = UdpSocket::bind((local, 0))?;
        sender.set_nonblocking(true)?;
        sender.set_multicast_ttl_v4(1)?;
        sender.set_multicast_loop_v4(true)?;
        sockopt::set_ip_multicast_if(&sender, &local)?;

        #[cfg(windows)]
        let receiver = ito_lt_sys::MulticastV4::open(local, DESTINATION, interface)?;
        #[cfg(not(windows))]
        let receiver = Self::receive_group(local)?;
        Ok(Self { sender, receiver })
    }

    #[cfg(not(windows))]
    fn receive_group(local: Ipv4Addr) -> io::Result<UdpSocket> {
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
        net::bind(&receiver, &DESTINATION)?;
        receiver.set_nonblocking(true)?;
        receiver.join_multicast_v4(&GROUP, &local)?;
        Ok(receiver)
    }

    pub(super) fn verify(&self, local: Ipv4Addr) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        ito_lt_sys::verify_multicast_v4(&self.receiver)?;
        #[cfg(windows)]
        self.receiver.verify()?;
        #[cfg(not(windows))]
        if self.receiver.local_addr()? != SocketAddr::V4(DESTINATION) {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        let sender = self.sender.local_addr()?;
        if sender.ip() != local
            || sender.port() < 1024
            || self.sender.multicast_ttl_v4()? != 1
            || sockopt::ip_multicast_if(&self.sender)? != local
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
        #[cfg(windows)]
        return self.receiver.read(buffer);
        #[cfg(not(windows))]
        match self.receiver.recv_from(buffer) {
            Ok((size, SocketAddr::V4(from))) => Ok(Some((size, from))),
            Ok((_, SocketAddr::V6(_))) => Err(io::ErrorKind::InvalidData.into()),
            Err(error) => Err(error),
        }
    }

    #[cfg(windows)]
    pub(super) fn leave(self, _local: Ipv4Addr) -> io::Result<()> {
        self.receiver.leave()
    }

    #[cfg(not(windows))]
    pub(super) fn leave(self, local: Ipv4Addr) -> io::Result<()> {
        self.receiver.leave_multicast_v4(&GROUP, &local)
    }
}
