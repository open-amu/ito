//! One connected socket per BEP 15 exchange. Connection IDs are local to
//! one request, origin and deadline. A retransmission reuses the same bytes.

#[cfg(test)]
mod tests;
mod wire;

use super::{
    Announce, Deadline, Endpoint, Result, TrackerError, TrackerReply,
    deadline::{SLICE, failure, retryable},
    endpoint::verify_peer,
};
use std::{
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant},
};

const MAX_UNRELATED: usize = 8;

pub(super) fn announce(
    origin: &Endpoint<'_>,
    address: SocketAddrV4,
    request: &Announce,
    deadline: &Deadline<'_>,
) -> Result<TrackerReply> {
    let connect = getrandom::u32().map_err(|_| TrackerError::Unavailable)?;
    let mut announce = getrandom::u32().map_err(|_| TrackerError::Unavailable)?;
    if connect == announce {
        announce ^= 1;
    }
    // Validate routing extensions before any datagram leaves the socket.
    let mut packet = wire::announce(request, origin.target, announce)?;
    deadline.remaining()?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(failure)?;
    socket.connect(address).map_err(failure)?;
    verify_peer(address, socket.peer_addr().map_err(failure)?)?;
    let mut buffer = vec![0; wire::MAX_REPLY + 1];
    let id = exchange(&socket, deadline, &wire::connect(connect), &mut buffer)?;
    if id.len() != 8 {
        return Err(TrackerError::Malformed);
    }
    packet[..8].copy_from_slice(id);
    let answer = exchange(&socket, deadline, &packet, &mut buffer)?;
    wire::reply(answer, request.num_want)
}

fn exchange<'a>(
    socket: &UdpSocket,
    deadline: &Deadline<'_>,
    packet: &[u8],
    buffer: &'a mut [u8],
) -> Result<&'a [u8]> {
    let mut unrelated = 0_usize;
    for seconds in [15, 30] {
        socket
            .set_write_timeout(Some(deadline.remaining()?.min(SLICE)))
            .map_err(failure)?;
        if socket.send(packet).map_err(failure)? != packet.len() {
            return Err(TrackerError::Unavailable);
        }
        let started = Instant::now();
        let wait = Duration::from_secs(seconds);
        while let Some(left) = wait.checked_sub(started.elapsed()).filter(|n| !n.is_zero()) {
            let timeout = deadline.remaining()?.min(left).min(SLICE);
            socket.set_read_timeout(Some(timeout)).map_err(failure)?;
            let length = match socket.recv(buffer) {
                Ok(length) => length,
                Err(error) if retryable(&error) => continue,
                Err(error) => return Err(failure(error)),
            };
            if wire::matches(packet, &buffer[..length])? {
                return Ok(&buffer[8..length]);
            }
            unrelated = unrelated.checked_add(1).ok_or(TrackerError::Limit)?;
            if unrelated > MAX_UNRELATED {
                return Err(TrackerError::Limit);
            }
        }
    }
    Err(TrackerError::Timeout)
}
