//! Serialize requests on a connected nonblocking socket. Each poll reads
//! at most one reply and submits at most one bounded datagram.

use super::packet::{ADDRESS_QUERY, Reply, Request, address_reply};
use std::{
    io::ErrorKind,
    net::UdpSocket,
    time::{Duration, Instant},
};

// A failure can start deletion in this same turn. Starting another
// exchange must not reset its I/O allowance or sample another clock.
pub(super) struct Turn {
    pub(super) now: Instant,
    received: bool,
    sent: bool,
}

impl Turn {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            now,
            received: false,
            sent: false,
        }
    }
}

enum Operation {
    Probe,
    Assign,
    Delete,
}

const BASE_DELAY_MS: u64 = 250;
const SHORT_ATTEMPTS: u8 = 3;
// Sum of the three waits, even if a suspended owner misses a retry.
const PROBE_BUDGET: Duration = Duration::from_millis(BASE_DELAY_MS * ((1 << SHORT_ATTEMPTS) - 1));

pub(super) enum Exchange {
    Unsent {
        discarded: u8,
    },
    Waiting {
        first: Instant,
        deadline: Instant,
        count: u8,
    },
}

impl Exchange {
    pub(super) fn new() -> Self {
        Self::Unsent { discarded: 0 }
    }

    /// A sent request remains a possible mapping until explicit deletion,
    /// even if there was never a well-formed answer.
    pub(super) fn sent(&self) -> bool {
        matches!(self, Self::Waiting { .. })
    }

    pub(super) fn probe(&mut self, socket: &UdpSocket, turn: &mut Turn) -> Result<bool, ()> {
        // Check before receiving. A queued response carries no arrival
        // timestamp and cannot justify a new mapping after the deadline.
        if let Self::Waiting { first, .. } = self
            && turn.now.checked_duration_since(*first).ok_or(())? >= PROBE_BUDGET
        {
            return Err(());
        }
        match self.poll(
            socket,
            turn,
            Operation::Probe,
            &ADDRESS_QUERY,
            address_reply,
        )? {
            Some((_, true)) => Ok(true),
            Some((_, false)) => Err(()),
            None => Ok(false),
        }
    }

    pub(super) fn mapping(
        &mut self,
        socket: &UdpSocket,
        turn: &mut Turn,
        request: Request,
    ) -> Result<Option<(Instant, Reply)>, ()> {
        let operation = if request.deleting() {
            Operation::Delete
        } else {
            Operation::Assign
        };
        self.poll(socket, turn, operation, &request.packet(), |data| {
            request.decode(data)
        })
    }

    fn poll<T>(
        &mut self,
        socket: &UdpSocket,
        turn: &mut Turn,
        operation: Operation,
        packet: &[u8],
        decode: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Option<(Instant, T)>, ()> {
        if turn.sent {
            return Ok(None);
        }
        let now = turn.now;
        // One extra byte detects truncation of an overlong datagram.
        let mut buffer = [0; 17];
        let received = if turn.received {
            // Only the first send of a deletion can follow another
            // operation's receive. Its acknowledgement needs a later turn.
            if self.sent() || !matches!(operation, Operation::Delete) {
                return Ok(None);
            }
            None
        } else {
            turn.received = true;
            match socket.recv(&mut buffer) {
                Ok(n) => Some(&buffer[..n]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => None,
                Err(error) if error.kind() == ErrorKind::Interrupted => return Ok(None),
                Err(_) => return Err(()),
            }
        };
        let (first, count) = match *self {
            Self::Unsent { discarded } => {
                // NAT-PMP replies carry no transaction ID. Never use an
                // already queued response to extend a previous grant.
                if received.is_some() && !matches!(operation, Operation::Delete) {
                    if discarded >= 8 {
                        return Err(());
                    }
                    *self = Self::Unsent {
                        discarded: discarded + 1,
                    };
                    return Ok(None);
                }
                (now, 0)
            }
            Self::Waiting {
                first,
                deadline,
                count,
            } => {
                if let Some(reply) = received.and_then(decode) {
                    return Ok(Some((first, reply)));
                }
                if now < deadline {
                    return Ok(None);
                }
                // Keep the RFC 6886 §3.1 grant schedule. Both discovery of
                // support and cleanup are bounded to 250, 500 and 1000 ms.
                let limit = match operation {
                    Operation::Probe | Operation::Delete => SHORT_ATTEMPTS,
                    Operation::Assign => 9,
                };
                if count >= limit {
                    return Err(());
                }
                (first, count)
            }
        };
        let delay = Duration::from_millis(BASE_DELAY_MS << count);
        let deadline = now.checked_add(delay).ok_or(())?;
        turn.sent = true;
        if socket.send(packet).map_err(|_| ())? != packet.len() {
            return Err(());
        }
        *self = Self::Waiting {
            first,
            deadline,
            count: count + 1,
        };
        Ok(None)
    }
}
