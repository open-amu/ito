//! Winsock can deliver traffic for several links on one shared port. Keep
//! the receiver, its provider function and its verified interface together.

#![allow(unsafe_code)]

mod interface;
mod packet;
#[cfg(test)]
mod tests;

use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    num::NonZeroU32,
    os::windows::io::{AsRawSocket, FromRawSocket},
    ptr,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, IN_ADDR, IN_ADDR_0, INVALID_SOCKET, IP_PKTINFO, IPPROTO_IP, IPPROTO_UDP,
    LPFN_WSARECVMSG, SO_RCVBUF, SO_REUSEADDR, SOCK_DGRAM, SOCKADDR_IN, SOCKET, SOL_SOCKET,
    WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSAGetLastError, WSASocketW, bind, getsockopt,
    setsockopt,
};

/// One nonblocking IPv4 group membership with a 64 KiB requested receive buffer.
/// The caller owns the socket until `leave` or drop. There are no background reads.
///
/// ```
/// use ito_lt_sys::MulticastV4;
/// fn retire(owner: MulticastV4) { let _ = owner.leave(); }
/// ```
/// ```compile_fail
/// use ito_lt_sys::MulticastV4;
/// fn retire(owner: MulticastV4) {
///     let _ = owner.leave();
///     let _ = owner.verify();
/// }
/// ```
pub struct MulticastV4 {
    socket: UdpSocket,
    receive: LPFN_WSARECVMSG,
    interface: NonZeroU32,
    local: Ipv4Addr,
    group: SocketAddrV4,
}

impl MulticastV4 {
    /// Resolve a unique preferred IPv4 assignment before binding either socket.
    /// Ambiguous or missing assignments require a fresh listener observation.
    pub fn resolve(local: Ipv4Addr) -> io::Result<NonZeroU32> {
        interface::index(local)
    }

    /// Open after binding the standard-library sender, which initializes Winsock.
    /// A failure closes any partial receiver. Retry only with a fresh grant.
    pub fn open(local: Ipv4Addr, group: SocketAddrV4, interface: NonZeroU32) -> io::Result<Self> {
        if !group.ip().is_multicast() || group.port() == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // IP_MREQ interprets a nonzero 0.x.x.x as a 24-bit interface index.
        // An address may migrate between the last check and the membership call.
        let membership = membership_index(interface)?;
        if Self::resolve(local)? != interface {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        // SAFETY: No protocol-info pointer is supplied. The result is checked
        // before transferring sole ownership to the standard library.
        let raw = unsafe {
            WSASocketW(
                AF_INET.into(),
                SOCK_DGRAM,
                IPPROTO_UDP,
                ptr::null(),
                0,
                WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        if raw == INVALID_SOCKET {
            return Err(last_error());
        }
        // SAFETY: The fresh UDP socket has no other owner and is closed exactly once.
        let socket = unsafe { UdpSocket::from_raw_socket(raw as _) };
        for (level, option, value) in [
            (SOL_SOCKET, SO_REUSEADDR, 1i32),
            (SOL_SOCKET, SO_RCVBUF, 64 << 10),
            (IPPROTO_IP, IP_PKTINFO, 1),
        ] {
            // SAFETY: Each listed option takes an input integer by value. The
            // socket and integer remain live until the synchronous call returns.
            if unsafe {
                setsockopt(
                    raw,
                    level,
                    option,
                    ptr::from_ref(&value).cast(),
                    size_of::<i32>() as i32,
                )
            } != 0
            {
                return Err(last_error());
            }
        }
        let address = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: group.port().to_be(),
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(local.octets()),
                },
            },
            ..Default::default()
        };
        // SAFETY: The IPv4 socket takes exactly this initialized address and
        // does not retain the pointer after bind.
        if unsafe {
            bind(
                raw,
                ptr::from_ref(&address).cast(),
                size_of_val(&address) as i32,
            )
        } != 0
        {
            return Err(last_error());
        }
        socket.set_nonblocking(true)?;
        socket.join_multicast_v4(group.ip(), &membership)?;
        let owner = Self {
            socket,
            receive: packet::provider(raw)?,
            local,
            group,
            interface,
        };
        owner.verify()?;
        Ok(owner)
    }

    fn raw(&self) -> SOCKET {
        self.socket.as_raw_socket() as SOCKET
    }

    /// Revoke this receiver on any loss of address or packet-info evidence.
    pub fn verify(&self) -> io::Result<()> {
        if Self::resolve(self.local)? != self.interface
            || self.socket.local_addr()? != SocketAddrV4::new(self.local, self.group.port()).into()
        {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        let mut enabled = 0i32;
        let mut len = size_of_val(&enabled) as i32;
        // SAFETY: Both outputs are writable and disjoint. The input length
        // limits the kernel to one integer on the borrowed receiver.
        if unsafe {
            getsockopt(
                self.raw(),
                IPPROTO_IP,
                IP_PKTINFO,
                ptr::from_mut(&mut enabled).cast(),
                &mut len,
            )
        } != 0
        {
            return Err(last_error());
        }
        if len != size_of_val(&enabled) as i32 || enabled == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    /// Consume at most one datagram. Count `None` as a discard. Stop the round on
    /// `WouldBlock`, revoke on other errors. Only parse the returned byte count.
    pub fn read(&self, buffer: &mut [u8]) -> io::Result<Option<(usize, SocketAddrV4)>> {
        packet::receive(self, buffer)
    }

    /// Drop the membership and close even if the interface has disappeared.
    pub fn leave(self) -> io::Result<()> {
        self.socket
            .leave_multicast_v4(self.group.ip(), &membership_index(self.interface)?)
    }
}

fn membership_index(interface: NonZeroU32) -> io::Result<Ipv4Addr> {
    if interface.get() > 0x00ff_ffff {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(Ipv4Addr::from(interface.get()))
}

fn last_error() -> io::Error {
    // SAFETY: This reads only the current thread's last Winsock error.
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}
