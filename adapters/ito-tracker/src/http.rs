//! A single HTTP/1.1 origin request. No automatic redirects, authentication
//! retries, cookies, connection reuse, proxy environment or decompression.

mod bencode;
mod framing;
mod proxy;
mod request;
#[cfg(test)]
mod tests;

use super::{
    Announce, Deadline, Endpoint, Result, TrackerError, TrackerReply,
    deadline::{SLICE, failure, retryable},
    endpoint::verify_peer,
};
use std::{
    io::{self, BufReader, Read, Write},
    net::{SocketAddr, SocketAddrV4, TcpStream},
    time::Duration,
};

const MAX_BODY: usize = 64 * 1024;
const CONNECT_LIMIT: Duration = Duration::from_secs(8);

pub(super) fn announce(
    origin: &Endpoint<'_>,
    address: SocketAddrV4,
    request: &Announce,
    deadline: &Deadline<'_>,
    tls: Option<std::sync::Arc<rustls::ClientConfig>>,
) -> Result<TrackerReply> {
    let bytes = request::encode(origin, request)?;
    let hop = request.proxy.map_or(address, |endpoint| endpoint.address());
    let socket = connect(hop, deadline.remaining()?, TcpStream::connect_timeout)?;
    let actual = socket.peer_addr().map_err(failure)?;
    let mut wire = Channel { socket, deadline };
    match request.proxy {
        None => verify_peer(address, actual)?,
        Some(endpoint) => proxy::connect(&mut wire, actual, endpoint, address)?,
    }
    deadline.remaining()?;
    let body = if let Some(config) = tls {
        let mut conn = crate::tls::connect(config, origin.host, &mut wire)?;
        deadline.remaining()?;
        exchange(rustls::Stream::new(&mut conn, &mut wire), bytes.as_bytes())?
    } else {
        exchange(wire, bytes.as_bytes())?
    };
    deadline.remaining()?;
    bencode::parse(&body, request.num_want, request.families)
}

fn connect(
    hop: SocketAddrV4,
    remaining: Duration,
    dial: impl FnOnce(&SocketAddr, Duration) -> io::Result<TcpStream>,
) -> Result<TcpStream> {
    // Allow TCP retransmission on this route without redialing, changing
    // the pinned address or extending the overall announce deadline.
    dial(&hop.into(), remaining.min(CONNECT_LIMIT)).map_err(|error| match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TrackerError::ConnectTimeout,
        _ => failure(error),
    })
}

// BufReader may satisfy many small header and body reads from a single
// chunk. Only actual socket reads need a fresh timeout and grant check.
struct Channel<'a> {
    socket: TcpStream,
    deadline: &'a Deadline<'a>,
}

impl Read for Channel<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        loop {
            let left = self
                .deadline
                .remaining()
                .map_err(|_| io::ErrorKind::TimedOut)?;
            self.socket.set_read_timeout(Some(left.min(SLICE)))?;
            match self.socket.read(data) {
                Err(error) if retryable(&error) => continue,
                result => return result,
            }
        }
    }
}

impl Write for Channel<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            let left = self
                .deadline
                .remaining()
                .map_err(|_| io::ErrorKind::TimedOut)?;
            self.socket.set_write_timeout(Some(left.min(SLICE)))?;
            match self.socket.write(data) {
                Err(error) if retryable(&error) => continue,
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn exchange(mut wire: impl Read + Write, request: &[u8]) -> Result<Vec<u8>> {
    wire.write_all(request).map_err(failure)?;
    wire.flush().map_err(failure)?;
    framing::read(&mut BufReader::new(wire))
}
