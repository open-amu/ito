//! Only an intact IPv4 packet with exactly one matching packet-info record
//! can become a candidate. A rejected datagram still costs one receive.

use super::{MulticastV4, interface::ipv4, last_error};
use std::{io, net::SocketAddrV4, ptr};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, CMSGHDR, IN_PKTINFO, IP_PKTINFO, IPPROTO_IP, LPFN_WSARECVMSG, MSG_CTRUNC, MSG_TRUNC,
    SIO_GET_EXTENSION_FUNCTION_POINTER, SOCKADDR_IN, SOCKET, WSABUF, WSAEMSGSIZE, WSAID_WSARECVMSG,
    WSAIoctl, WSAMSG,
};

// IP_PKTINFO is the only ancillary option enabled. Both WSA_CMSG_LEN and
// WSA_CMSG_SPACE for this payload equal the size of the aligned pair on x64.
#[derive(Default)]
#[repr(C)]
struct Control {
    header: CMSGHDR,
    info: IN_PKTINFO,
}

const _: () = assert!(size_of::<Control>() == 24 && size_of::<CMSGHDR>() == 16);

impl Control {
    fn matches(&self, message: &WSAMSG, interface: u32, group: std::net::Ipv4Addr) -> bool {
        message.dwFlags & (MSG_TRUNC | MSG_CTRUNC) == 0
            && message.Control.len as usize == size_of::<Self>()
            && self.header.cmsg_len == size_of::<Self>()
            && self.header.cmsg_level == IPPROTO_IP
            && self.header.cmsg_type == IP_PKTINFO
            && self.info.ipi_ifindex == interface
            && ipv4(self.info.ipi_addr) == group
    }
}

pub(super) fn receive(
    owner: &MulticastV4,
    buffer: &mut [u8],
) -> io::Result<Option<(usize, SocketAddrV4)>> {
    let mut from = SOCKADDR_IN::default();
    let mut payload = WSABUF {
        len: u32::try_from(buffer.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
        buf: buffer.as_mut_ptr(),
    };
    let mut control = Control::default();
    let mut message = WSAMSG {
        name: ptr::from_mut(&mut from).cast(),
        namelen: size_of::<SOCKADDR_IN>() as i32,
        lpBuffers: &mut payload,
        dwBufferCount: 1,
        Control: WSABUF {
            len: size_of::<Control>() as u32,
            buf: ptr::from_mut(&mut control).cast(),
        },
        dwFlags: 0,
    };
    let mut received = 0;
    let receive = owner.receive.ok_or(io::ErrorKind::InvalidData)?;
    // SAFETY: The provider function came from this live socket. The message
    // names disjoint, writable buffers with exact capacities. A synchronous
    // call with no overlapped operation or callback cannot retain them.
    if unsafe {
        receive(
            owner.raw(),
            &mut message,
            &mut received,
            ptr::null_mut(),
            None,
        )
    } != 0
    {
        let error = last_error();
        return if error.raw_os_error() == Some(WSAEMSGSIZE) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    if received as usize > buffer.len()
        || message.namelen != size_of::<SOCKADDR_IN>() as i32
        || from.sin_family != AF_INET
        || !control.matches(&message, owner.interface.get(), *owner.group.ip())
    {
        return Ok(None);
    }
    let source = SocketAddrV4::new(ipv4(from.sin_addr), u16::from_be(from.sin_port));
    Ok(Some((received as usize, source)))
}

pub(super) fn provider(raw: SOCKET) -> io::Result<LPFN_WSARECVMSG> {
    let mut receive: LPFN_WSARECVMSG = None;
    let mut bytes = 0;
    let capacity = size_of_val(&receive) as u32;
    // SAFETY: The extension GUID fixes the output type. Both outputs are
    // writable for this synchronous call on the receiver's Winsock provider.
    if unsafe {
        WSAIoctl(
            raw,
            SIO_GET_EXTENSION_FUNCTION_POINTER,
            ptr::from_ref(&WSAID_WSARECVMSG).cast(),
            size_of_val(&WSAID_WSARECVMSG) as u32,
            ptr::from_mut(&mut receive).cast(),
            capacity,
            &mut bytes,
            ptr::null_mut(),
            None,
        )
    } != 0
    {
        return Err(last_error());
    }
    if bytes != capacity || receive.is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(receive)
}

#[cfg(test)]
mod tests;
