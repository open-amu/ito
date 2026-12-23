//! Measure a grant from the first possible application, never from receipt.
//! Either expired leg withdraws the entire externally advertised endpoint.

use super::packet::Reply;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct Leg {
    pub(super) port: u16,
    pub(super) renew: Instant,
    pub(super) expires: Instant,
}

#[derive(Default)]
pub(super) struct GatewayClock(Option<(u32, Instant)>);

impl GatewayClock {
    pub(super) fn confirm(&mut self, reply: Reply, first: Instant, now: Instant) -> Option<Leg> {
        let Reply::Assigned {
            gateway_seconds,
            port,
            seconds,
        } = reply
        else {
            return None;
        };
        if let Some((prior, received)) = self.0 {
            // RFC 6886 §3.6 discounts clock drift and two seconds of
            // quantization. Never publish mixed pre- and post-reset grants.
            let elapsed = now.checked_duration_since(received)?.as_nanos();
            let expected = u128::from(prior) * 8_000_000_000 + elapsed * 7;
            if expected > (u128::from(gateway_seconds) + 2) * 8_000_000_000 {
                return None;
            }
        }
        self.0 = Some((gateway_seconds, now));
        let duration = Duration::from_secs(seconds.into());
        let expires = first.checked_add(duration)?;
        let renew = first.checked_add(duration / 2)?;
        (now < expires).then_some(Leg {
            port,
            renew,
            expires,
        })
    }
}

/// Verified external ports. A fresh poll is required before use, including
/// after a resume or interface change. This snapshot cannot extend a lease.
///
/// ```
/// use ito_libtorrent::mapping::MappedPorts;
/// fn published(ports: MappedPorts) -> u16 { ports.tcp() }
/// ```
/// ```compile_fail
/// use ito_libtorrent::mapping::MappedPorts;
/// fn published(ports: MappedPorts) -> u16 { ports.tcp() }
/// fn replace(ports: MappedPorts) -> MappedPorts { MappedPorts { tcp: 0, ..ports } }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MappedPorts {
    tcp: u16,
    udp: Option<u16>,
    renew: Instant,
    expires: Instant,
}

impl MappedPorts {
    pub(super) fn combine(tcp: Leg, udp: Option<Leg>) -> Self {
        Self {
            tcp: tcp.port,
            udp: udp.map(|leg| leg.port),
            renew: udp.map_or(tcp.renew, |leg| tcp.renew.min(leg.renew)),
            expires: udp.map_or(tcp.expires, |leg| tcp.expires.min(leg.expires)),
        }
    }

    /// TCP port returned by the gateway, potentially different from the listener.
    pub fn tcp(self) -> u16 {
        self.tcp
    }
    /// UDP port returned by the gateway if uTP is enabled.
    pub fn udp(self) -> Option<u16> {
        self.udp
    }
    /// Halfway through the earliest renewal interval.
    pub fn renew_at(self) -> Instant {
        self.renew
    }
    /// First instant either protocol may no longer be reachable.
    pub fn expires(self) -> Instant {
        self.expires
    }
}
