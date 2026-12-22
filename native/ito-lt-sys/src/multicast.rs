//! Linux defaults to receiving groups joined by other sockets. Keep the
//! option and its readback together at the descriptor boundary.

#![allow(unsafe_code)]

use std::{io, net::UdpSocket, os::fd::AsRawFd};

/// Restrict this IPv4 receiver to its own memberships before binding it.
/// The caller retains ownership and must close the socket on error.
pub fn restrict_multicast_v4(socket: &UdpSocket) -> io::Result<()> {
    let disabled: libc::c_int = 0;
    // SAFETY: The socket and the initialized integer outlive this synchronous
    // call. The option consumes exactly one native integer by value.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_ALL,
            std::ptr::from_ref(&disabled).cast(),
            size_of_val(&disabled) as libc::socklen_t,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    verify_multicast_v4(socket)
}

/// Reject a receiver that can still receive traffic for other sockets'
/// groups. On failure revoke the socket before admitting more candidates.
pub fn verify_multicast_v4(socket: &UdpSocket) -> io::Result<()> {
    let mut enabled: libc::c_int = 1;
    let capacity = size_of_val(&enabled) as libc::socklen_t;
    let mut length = capacity;
    // SAFETY: The borrowed descriptor remains live and both writable outputs
    // are disjoint. The kernel receives the exact capacity of the integer.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_ALL,
            std::ptr::from_mut(&mut enabled).cast(),
            &mut length,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    if length != capacity || enabled != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
