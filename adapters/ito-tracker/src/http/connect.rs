//! The first hop owns one socket for the entire handshake. Polling never
//! redials, so a slow SYN can be retransmitted without delaying withdrawal.

mod socket;
#[cfg(test)]
mod tests;

#[cfg(windows)]
pub(super) use socket::Winsock;

use super::{Deadline, Result, SLICE, TrackerError, failure};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use std::{
    io,
    net::{SocketAddrV4, TcpStream},
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(8);

pub(super) fn open(hop: SocketAddrV4, deadline: &Deadline<'_>) -> Result<TcpStream> {
    dial(socket::nonblocking(), hop, deadline)
}

fn dial(
    stream: io::Result<TcpStream>,
    hop: SocketAddrV4,
    deadline: &Deadline<'_>,
) -> Result<TcpStream> {
    // Setup and poll errors come from this host. Only connect or SO_ERROR
    // can report a refusal from the selected address.
    let stream = stream.map_err(|_| TrackerError::RouteUnavailable)?;
    let remaining = deadline.remaining()?;
    let start = Instant::now();
    match rustix::net::connect(&stream, &hop) {
        Ok(()) => {}
        Err(Errno::INPROGRESS | Errno::WOULDBLOCK | Errno::INTR) => {
            wait(
                deadline,
                remaining,
                || start.elapsed(),
                |slice| {
                    let timeout =
                        Timespec::try_from(slice).map_err(|_| io::ErrorKind::InvalidInput)?;
                    let mut fds = [PollFd::new(&stream, PollFlags::OUT)];
                    Ok(poll(&mut fds, Some(&timeout))? != 0)
                },
            )?;
        }
        Err(error) => return Err(tcp_error(error.into())),
    }
    // A refused connection can also wake a writable poll. The caller
    // verifies the connected address before writing any protocol bytes.
    if let Some(error) = stream
        .take_error()
        .map_err(|_| TrackerError::RouteUnavailable)?
    {
        return Err(tcp_error(error));
    }
    stream
        .set_nonblocking(false)
        .map_err(|_| TrackerError::RouteUnavailable)?;
    Ok(stream)
}

fn wait(
    deadline: &Deadline<'_>,
    remaining: Duration,
    elapsed: impl Fn() -> Duration,
    mut writable: impl FnMut(Duration) -> io::Result<bool>,
) -> Result<()> {
    let budget = remaining.min(LIMIT);
    loop {
        let left = budget.saturating_sub(elapsed());
        if left.is_zero() {
            return Err(TrackerError::ConnectTimeout);
        }
        let result = writable(left.min(SLICE));
        // Check permission even after a wakeup, interruption or error.
        deadline.remaining().map_err(|error| match error {
            TrackerError::Timeout => TrackerError::ConnectTimeout,
            other => other,
        })?;
        if elapsed() >= budget {
            return Err(TrackerError::ConnectTimeout);
        }
        match result {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(TrackerError::RouteUnavailable),
        }
    }
}

fn tcp_error(error: io::Error) -> TrackerError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TrackerError::ConnectTimeout,
        _ => failure(error),
    }
}
