//! Fixed-size, integer-only buffers match ito_discovery.h. Never expose a
//! raw token to callers or retain an address borrowed from a Rust slice.

use super::{NativeError, NonZeroU64, check_abi, endpoint::Endpoint, limit, status};
use crate::{
    DiscoveryMode, DiscoveryReply, DiscoveryStatus, MAX_DHT_BOOTSTRAP, MAX_DHT_PEERS,
    tracker_peer_allowed,
};
use core::net::{IpAddr, SocketAddr};

#[derive(Default)]
#[repr(C)]
struct Status {
    sent: u64,
    dropped: u64,
    running: u32,
    mode: u32,
    port: u32,
    lost: u32,
    bootstrapped: u32,
    reserved: u32,
}

#[repr(C)]
struct Reply {
    topic: [u8; 20],
    count: u32,
    peers: [Endpoint; MAX_DHT_PEERS],
}

const _: () = {
    assert!(size_of::<Status>() == 40);
    assert!(size_of::<Reply>() == 3096);
};

// SAFETY: The bridge catches all C++ exceptions. All inputs are borrowed
// only during the call and all outputs are exclusive, initialized records.
unsafe extern "C" {
    fn ito_lt_dht_open(
        local: Endpoint,
        nodes: *const Endpoint,
        count: u32,
        mode: u32,
        session: *mut u64,
    ) -> u32;
    fn ito_lt_dht_inspect(session: u64, output: *mut Status) -> u32;
    fn ito_lt_dht_query(
        session: u64,
        topic: *const u8,
        length: u32,
        port: u32,
        grant: *mut u64,
    ) -> u32;
    fn ito_lt_dht_release(session: u64, grant: u64) -> u32;
    fn ito_lt_dht_poll(session: u64, output: *mut Reply) -> u32;
    fn ito_lt_dht_close(session: u64) -> u32;
}

/// One public query or announcement on its original DHT session. Copies address
/// the same permission. Releasing it once invalidates every copy. A
/// session close invalidates all its grants, even on a reused slot.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct DiscoveryGrant {
    session: NonZeroU64,
    serial: NonZeroU64,
}

impl core::fmt::Debug for DiscoveryGrant {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("DiscoveryGrant")
    }
}

pub(crate) struct Handle {
    token: Option<NonZeroU64>,
    ipv6: bool,
}

impl Handle {
    pub(crate) fn open(
        local: IpAddr,
        nodes: &[SocketAddr],
        mode: DiscoveryMode,
    ) -> Result<Self, NativeError> {
        check_abi()?;
        let count = limit(nodes.len(), MAX_DHT_BOOTSTRAP)?;
        let mut raw = [Endpoint::default(); MAX_DHT_BOOTSTRAP];
        for (entry, peer) in raw.iter_mut().zip(nodes) {
            *entry = Endpoint::new(*peer)?;
        }
        let bind = Endpoint::new(SocketAddr::new(local, 0))?;
        let mut token = 0;
        // SAFETY: count fits the initialized stack array, independent of the token.
        status(unsafe { ito_lt_dht_open(bind, raw.as_ptr(), count, mode as u32, &mut token) })?;
        Ok(Self {
            token: Some(NonZeroU64::new(token).ok_or(NativeError::Protocol)?),
            ipv6: local.is_ipv6(),
        })
    }

    fn token(&self) -> Result<u64, NativeError> {
        self.token.map(NonZeroU64::get).ok_or(NativeError::Stale)
    }

    pub(crate) fn inspect(&self) -> Result<DiscoveryStatus, NativeError> {
        let mut output = Status::default();
        // SAFETY: The output is uniquely borrowed and no pointers escape.
        status(unsafe { ito_lt_dht_inspect(self.token()?, &mut output) })?;
        let port = u16::try_from(output.port).map_err(|_| NativeError::Protocol)?;
        if output.reserved != 0
            || output.bootstrapped > output.running
            || !matches!(
                (output.running, output.lost, port),
                (1, 0, 1024..) | (0, 1, 0)
            )
        {
            return Err(NativeError::Protocol);
        }
        Ok(DiscoveryStatus {
            running: output.running != 0,
            bootstrapped: output.bootstrapped != 0,
            mode: match output.mode {
                0 => DiscoveryMode::Node,
                1 => DiscoveryMode::ReadOnly,
                2 => DiscoveryMode::Client,
                _ => return Err(NativeError::Protocol),
            },
            port,
            sent: output.sent,
            dropped: output.dropped,
            lost: output.lost != 0,
        })
    }

    pub(crate) fn query(
        &mut self,
        topic: [u8; 20],
        port: u16,
    ) -> Result<DiscoveryGrant, NativeError> {
        let session = self.token.ok_or(NativeError::Stale)?;
        let mut grant = 0;
        // SAFETY: The fixed array and disjoint scalar output remain live
        // through the call. Native retains neither pointer.
        status(unsafe {
            ito_lt_dht_query(session.get(), topic.as_ptr(), 20, port.into(), &mut grant)
        })?;
        Ok(DiscoveryGrant {
            session,
            serial: NonZeroU64::new(grant).ok_or(NativeError::Protocol)?,
        })
    }

    pub(crate) fn release(&mut self, grant: DiscoveryGrant) -> Result<(), NativeError> {
        if self.token != Some(grant.session) {
            return Err(NativeError::Stale);
        }
        // SAFETY: This session issued the token. Native also checks
        // session generation and the still-current grant serial.
        status(unsafe { ito_lt_dht_release(grant.session.get(), grant.serial.get()) })
    }

    pub(crate) fn poll(&mut self) -> Result<Option<DiscoveryReply>, NativeError> {
        let mut output = Reply {
            topic: [0; 20],
            count: 0,
            peers: [Endpoint::default(); MAX_DHT_PEERS],
        };
        // SAFETY: Reply contains its entire fixed-capacity output array.
        status(unsafe { ito_lt_dht_poll(self.token()?, &mut output) })?;
        output.decode(self.ipv6)
    }

    pub(crate) fn close(mut self) -> Result<(), NativeError> {
        let token = self.token.take().ok_or(NativeError::Stale)?;
        // SAFETY: The token was removed, so Drop cannot close it again.
        status(unsafe { ito_lt_dht_close(token.get()) })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            // SAFETY: This owner holds the sole live session generation.
            let _ = unsafe { ito_lt_dht_close(token.get()) };
        }
    }
}

impl Reply {
    fn decode(self, ipv6: bool) -> Result<Option<DiscoveryReply>, NativeError> {
        let entries = self
            .peers
            .get(..self.count as usize)
            .ok_or(NativeError::Protocol)?;
        if entries.is_empty() {
            return Ok(None);
        }
        if self.topic == [0; 20] {
            return Err(NativeError::Protocol);
        }
        let mut peers = Vec::with_capacity(entries.len());
        for entry in entries {
            let peer = entry.decode()?;
            if peer.is_ipv6() != ipv6 || !tracker_peer_allowed(peer) || peers.contains(&peer) {
                return Err(NativeError::Protocol);
            }
            peers.push(peer);
        }
        Ok(Some(DiscoveryReply {
            topic: self.topic,
            peers,
        }))
    }
}

#[cfg(test)]
mod tests;
