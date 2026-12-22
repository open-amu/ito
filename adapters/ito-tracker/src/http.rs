//! A single HTTP/1.1 origin request. No automatic redirects, authentication
//! retries, cookies, connection reuse, proxy environment or decompression.

mod bencode;
mod framing;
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
    net::{SocketAddrV4, TcpStream},
    time::Duration,
};

const MAX_BODY: usize = 64 * 1024;

pub(super) fn announce(
    origin: &Endpoint<'_>,
    address: SocketAddrV4,
    request: &Announce,
    deadline: &Deadline<'_>,
) -> Result<TrackerReply> {
    let bytes = request::encode(origin, request)?;
    let timeout = deadline.remaining()?.min(Duration::from_secs(3));
    let mut socket = TcpStream::connect_timeout(&address.into(), timeout).map_err(failure)?;
    verify_peer(address, socket.peer_addr().map_err(failure)?)?;
    let mut pending = bytes.as_bytes();
    while !pending.is_empty() {
        socket
            .set_write_timeout(Some(deadline.remaining()?.min(SLICE)))
            .map_err(failure)?;
        match socket.write(pending) {
            Ok(0) => return Err(TrackerError::Unavailable),
            Ok(n) => pending = &pending[n..],
            Err(error) if retryable(&error) => continue,
            Err(error) => return Err(failure(error)),
        }
    }
    let mut reader = BufReader::new(Receiver { socket, deadline });
    let body = framing::read(&mut reader)?;
    deadline.remaining()?;
    bencode::parse(&body, request.num_want)
}

// BufReader may satisfy many small header and body reads from a single
// chunk. Only actual socket reads need a fresh timeout and grant check.
struct Receiver<'a> {
    socket: TcpStream,
    deadline: &'a Deadline<'a>,
}

impl Read for Receiver<'_> {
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
