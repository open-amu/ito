//! Reject partial or inconsistent listener evidence before the driver sees it.

use super::{NativeError, Route, TrackerPolicy};
use crate::ListenerPolicy;
use core::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4};

#[derive(Default, PartialEq, Eq)]
#[repr(C)]
pub(super) struct Listener {
    address: u32,
    port: u32,
    flags: u32,
    prefix: u32,
    interface_index: u32,
    ipv6: [u8; 16],
}

impl Listener {
    pub(super) fn encode(value: ListenerPolicy) -> Result<Self, NativeError> {
        let raw = Self {
            address: value.endpoint.ip().to_bits(),
            interface_index: value.interface.get(),
            port: value.endpoint.port().into(),
            flags: u32::from(value.utp) | (u32::from(value.outbound_tcp) << 1),
            prefix: value.prefix.unwrap_or_default().into(),
            ipv6: value.ipv6.unwrap_or(Ipv6Addr::UNSPECIFIED).octets(),
        };
        if raw.decode(64) != Ok(Some(value)) {
            return Err(NativeError::Invalid);
        }
        Ok(raw)
    }

    pub(super) fn decode(&self, bits: u32) -> Result<Option<ListenerPolicy>, NativeError> {
        if bits & 64 == 0 {
            if bits & 32 != 0 || *self != Self::default() {
                return Err(NativeError::Protocol);
            }
            return Ok(None);
        }
        let port = u16::try_from(self.port).map_err(|_| NativeError::Protocol)?;
        if self.address == 0
            || port < 1024
            || self.flags > 3
            || self.prefix > 30
            || (bits & 32 != 0 && self.prefix == 0)
        {
            return Err(NativeError::Protocol);
        }
        Ok(Some(ListenerPolicy {
            interface: core::num::NonZeroU32::new(self.interface_index)
                .ok_or(NativeError::Protocol)?,
            endpoint: SocketAddrV4::new(Ipv4Addr::from_bits(self.address), port),
            ipv6: (self.ipv6 != [0; 16]).then_some(self.ipv6.into()),
            prefix: (self.prefix != 0).then_some(self.prefix as u8),
            utp: self.flags & 1 != 0,
            outbound_tcp: self.flags & 2 != 0,
        }))
    }
}

impl Route {
    pub(super) fn validate_counts(&self, policy: TrackerPolicy, out: u32, limit: u32) -> bool {
        let c = self.counts;
        let Some(total) = c.inbound.checked_add(out) else {
            return false;
        };
        total <= limit
            && c.utp_in <= c.inbound
            && c.utp_out <= out
            && c.local <= total
            && c.ipv6 <= total - c.local
            && c.multicast <= c.local
            && (c.inbound == 0 || policy.listener.is_some())
            && (c.utp_in + c.utp_out == 0 || policy.listener.is_some_and(|l| l.utp))
            && (c.ipv6 == 0 || policy.listener.is_some_and(|l| l.ipv6.is_some()))
            && (c.local == 0 || policy.listener.is_some_and(|l| l.prefix.is_some()))
            && (c.multicast == 0 || policy.multicast)
            && (out == c.utp_out || policy.listener.is_none_or(|l| l.outbound_tcp))
    }
}
