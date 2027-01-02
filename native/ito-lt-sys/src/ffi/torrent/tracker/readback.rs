//! Cross-check source counts and live resources before exposing
//! any part of a native route observation.

use super::{MAX_BATCH, NativeError, Route, TrackerPolicy, TrackerRoute, Transport};

const OUTBOUND_IPV6: u32 = 128;

impl Route {
    pub(super) fn decode(self) -> Result<TrackerRoute, NativeError> {
        let transport = self.transport.decode()?;
        let policy = TrackerPolicy {
            http: self.protocols & 1 != 0,
            udp: self.protocols & 2 != 0,
            https: self.protocols & 4 != 0,
            dht: self.protocols & 8 != 0,
            pex: self.protocols & 16 != 0,
            listener: self.listener.decode(self.protocols)?,
            multicast: self.protocols & 32 != 0,
            outbound_ipv6: self.protocols & OUTBOUND_IPV6 != 0,
            proxy_port: core::num::NonZeroU16::new(
                u16::try_from(self.proxy_port).map_err(|_| NativeError::Protocol)?,
            ),
        };
        if policy.proxy_port.is_some()
            && (self.proxy_port < 1024
                || self.protocols & !5 != 0
                || transport == Transport::CLOSED)
        {
            return Err(NativeError::Protocol);
        }
        let sources = self.protocols & !OUTBOUND_IPV6;
        if sources > 127
            || (policy.listener.is_some() && policy.outbound_ipv6)
            || (self.protocols != 0 && transport == Transport::CLOSED)
            || (sources == 0 && self.candidates != 0)
            || (self.http > 0 && !policy.http)
            || (self.udp > 0 && !policy.udp)
            || (self.https > 0 && !policy.https)
            || (self.dht > 0 && !policy.dht)
            || (self.pex > 0 && !policy.pex)
            || self.candidates > Transport::MAX_SESSION_CONNECTIONS.max(MAX_BATCH as u32)
            || self
                .http
                .checked_add(self.udp)
                .and_then(|n| n.checked_add(self.https))
                .and_then(|n| n.checked_add(self.pex))
                .and_then(|n| n.checked_add(self.dht))
                .and_then(|n| n.checked_add(self.counts.multicast))
                .is_none_or(|total| {
                    total > self.candidates
                        || !self.validate_counts(
                            policy,
                            total,
                            transport.limits().unwrap_or_default().0,
                        )
                })
        {
            return Err(NativeError::Protocol);
        }
        Ok(TrackerRoute {
            transport,
            policy,
            http: self.http,
            udp: self.udp,
            https: self.https,
            dht: self.dht,
            pex: self.pex,
            counts: self.counts,
        })
    }
}
