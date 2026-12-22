//! Serialize requests on a connected nonblocking socket. Each poll reads
//! at most one reply and submits at most one bounded datagram.

use super::packet::{Reply, Request};
use std::{
    io::ErrorKind,
    net::UdpSocket,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
enum Attempt {
    Unsent {
        discarded: u8,
    },
    Waiting {
        first: Instant,
        deadline: Instant,
        count: u8,
    },
}

pub(super) struct Exchange {
    pub(super) request: Request,
    attempt: Attempt,
}

impl Exchange {
    pub(super) fn new(request: Request) -> Self {
        Self {
            request,
            attempt: Attempt::Unsent { discarded: 0 },
        }
    }

    /// A sent request remains a possible mapping until explicit deletion,
    /// even if there was never a well-formed answer.
    pub(super) fn sent(&self) -> bool {
        matches!(self.attempt, Attempt::Waiting { .. })
    }

    pub(super) fn poll(
        &mut self,
        socket: &UdpSocket,
        now: Instant,
    ) -> Result<Option<(Instant, Reply)>, ()> {
        // One extra byte detects truncation of an overlong datagram.
        let mut buffer = [0; 17];
        let received = match socket.recv(&mut buffer) {
            Ok(n) => Some(&buffer[..n]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => None,
            Err(error) if error.kind() == ErrorKind::Interrupted => return Ok(None),
            Err(_) => return Err(()),
        };
        let (first, count) = match self.attempt {
            Attempt::Unsent { discarded } => {
                // NAT-PMP replies carry no transaction ID. Never use an
                // already queued response to extend a previous grant.
                if received.is_some() && !self.request.deleting() {
                    if discarded >= 8 {
                        return Err(());
                    }
                    self.attempt = Attempt::Unsent {
                        discarded: discarded + 1,
                    };
                    return Ok(None);
                }
                (now, 0)
            }
            Attempt::Waiting {
                first,
                deadline,
                count,
            } => {
                if let Some(reply) = received.and_then(|packet| self.request.decode(packet)) {
                    return Ok(Some((first, reply)));
                }
                if now < deadline {
                    return Ok(None);
                }
                // Nine attempts for grants. RFC 6886 §3.1 allows a shorter
                // cleanup schedule so an unreachable router cannot hold exit.
                if count >= if self.request.deleting() { 3 } else { 9 } {
                    return Err(());
                }
                (first, count)
            }
        };
        let delay = Duration::from_millis(250_u64 << count);
        let deadline = now.checked_add(delay).ok_or(())?;
        let bytes = self.request.packet();
        if socket.send(&bytes).map_err(|_| ())? != bytes.len() {
            return Err(());
        }
        self.attempt = Attempt::Waiting {
            first,
            deadline,
            count: count + 1,
        };
        Ok(None)
    }
}
