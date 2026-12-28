//! Prepare the unconnected descriptor before giving it a destination.
//! Do not pass an authorized connection to a subsequently launched child.

use rustix::net::{self, AddressFamily, SocketType};
use std::{io, net::TcpStream};

pub(super) fn nonblocking() -> io::Result<TcpStream> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let socket = net::socket_with(
        AddressFamily::INET,
        SocketType::STREAM,
        net::SocketFlags::CLOEXEC,
        None,
    )?;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let socket = net::socket(AddressFamily::INET, SocketType::STREAM, None)?;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
    #[cfg(target_vendor = "apple")]
    net::sockopt::set_socket_nosigpipe(&socket, true)?;
    #[cfg(windows)]
    let socket = {
        // OwnedSocket clones are non-inheritable. Discard the original
        // before nonblocking connect can grant it access to the first hop.
        let private = socket.try_clone()?;
        drop(socket);
        private
    };
    let stream = TcpStream::from(socket);
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// One Winsock reference per announce, released after the socket on all exits.
#[cfg(windows)]
pub(in crate::http) struct Winsock(());

#[cfg(windows)]
impl Winsock {
    pub(in crate::http) fn start() -> crate::Result<Self> {
        net::wsa_startup().map_err(|_| crate::TrackerError::RouteUnavailable)?;
        Ok(Self(()))
    }
}

#[cfg(windows)]
impl Drop for Winsock {
    fn drop(&mut self) {
        let _ = net::wsa_cleanup();
    }
}
