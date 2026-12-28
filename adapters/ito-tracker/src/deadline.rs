//! One monotonic budget spans connect, every partial transfer and UDP
//! retries. Slow progress and unrelated datagrams never extend it.

use super::{Result, TrackerError};
use std::{
    cell::Cell,
    io,
    time::{Duration, Instant},
};

pub(super) const SLICE: Duration = Duration::from_millis(200);

pub(super) struct Deadline<'a> {
    end: Instant,
    current: &'a dyn Fn() -> bool,
    cancelled: Cell<bool>,
}

impl<'a> Deadline<'a> {
    pub(super) fn new(timeout: Duration, current: &'a dyn Fn() -> bool) -> Result<Self> {
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(TrackerError::Limit)?;
        Ok(Self {
            end,
            current,
            cancelled: Cell::new(false),
        })
    }

    pub(super) fn finish<T>(&self, reply: Result<T>) -> Result<T> {
        // Preserve local failures and the TCP phase even as the deadline
        // expires. Withdrawal still discards every result.
        match (self.remaining(), reply) {
            (
                Err(TrackerError::Timeout),
                Err(
                    error @ (TrackerError::ConnectTimeout
                    | TrackerError::RouteUnavailable
                    | TrackerError::TrustUnavailable),
                ),
            ) => Err(error),
            (Err(error), _) => Err(error),
            (Ok(_), reply) => reply,
        }
    }

    pub(super) fn remaining(&self) -> Result<Duration> {
        if self.cancelled.get() || !(self.current)() {
            self.cancelled.set(true);
            return Err(TrackerError::Cancelled);
        }
        self.end
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(TrackerError::Timeout)
    }
}

pub(super) fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

pub(super) fn failure(error: io::Error) -> TrackerError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TrackerError::Timeout,
        io::ErrorKind::NetworkDown
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::AddrNotAvailable => TrackerError::RouteUnavailable,
        io::ErrorKind::UnexpectedEof => TrackerError::Malformed,
        _ => TrackerError::Unavailable,
    }
}
