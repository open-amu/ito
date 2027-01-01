//! RFC 6886 §§3.3–3.4. A zero internal port deletes unrelated mappings.
//! Only host-authorized ports can enter a request, including cleanup.

use super::MappingGrant;

pub(super) const LIFETIME: u32 = 7200;

// RFC 6886 §3.2. Only the response status proves protocol support.
// The reported address is neither a peer nor authority to change routes.
pub(super) const ADDRESS_QUERY: [u8; 2] = [0, 0];

pub(super) fn address_reply(bytes: &[u8]) -> Option<bool> {
    let packet: &[u8; 12] = bytes.try_into().ok()?;
    (packet[..2] == [0, 128]).then_some(packet[2..4] == [0, 0])
}

#[derive(Clone, Copy)]
pub(super) enum Protocol {
    Tcp = 2,
    Udp = 1,
}

#[derive(Clone, Copy)]
pub(super) struct Request {
    protocol: Protocol,
    internal: u16,
    external: u16,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Reply {
    Denied,
    Deleted,
    Assigned {
        gateway_seconds: u32,
        port: u16,
        seconds: u32,
    },
}

impl Request {
    pub(super) fn new(grant: MappingGrant, protocol: Protocol) -> Option<Self> {
        let internal = match protocol {
            Protocol::Tcp => grant.tcp(),
            Protocol::Udp => grant.udp()?,
        };
        Some(Self {
            protocol,
            internal,
            external: internal,
        })
    }

    pub(super) fn renew(mut self, port: u16) -> Self {
        self.external = port;
        self
    }

    pub(super) fn delete(mut self) -> Self {
        self.external = 0;
        self
    }

    pub(super) fn deleting(self) -> bool {
        self.external == 0
    }

    pub(super) fn packet(self) -> [u8; 12] {
        let mut bytes = [0; 12];
        bytes[1] = self.protocol as u8;
        bytes[4..6].copy_from_slice(&self.internal.to_be_bytes());
        bytes[6..8].copy_from_slice(&self.external.to_be_bytes());
        if !self.deleting() {
            bytes[8..].copy_from_slice(&LIFETIME.to_be_bytes());
        }
        bytes
    }

    pub(super) fn decode(self, bytes: &[u8]) -> Option<Reply> {
        let bytes: &[u8; 16] = bytes.try_into().ok()?;
        if bytes[0] != 0
            || bytes[1] != 128 + self.protocol as u8
            || bytes[8..10] != self.internal.to_be_bytes()
        {
            return None;
        }
        if bytes[2..4] != [0, 0] {
            return Some(Reply::Denied);
        }
        let port = u16::from_be_bytes([bytes[10], bytes[11]]);
        let seconds = u32::from_be_bytes(bytes[12..].try_into().ok()?);
        if self.deleting() {
            // A delayed positive mapping response cannot prove deletion.
            return (port == 0 && seconds == 0).then_some(Reply::Deleted);
        }
        if port < 1024 || !(1..=LIFETIME).contains(&seconds) {
            return Some(Reply::Denied);
        }
        let gateway_seconds = u32::from_be_bytes(bytes[4..8].try_into().ok()?);
        Some(Reply::Assigned {
            gateway_seconds,
            port,
            seconds,
        })
    }
}
