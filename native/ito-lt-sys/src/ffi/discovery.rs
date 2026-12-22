//! Fixed-size, integer-only buffers match ito_discovery.h. Never expose a
//! raw token to callers or retain an address borrowed from a Rust slice.

use super::{NativeError, NonZeroU64, check_abi, limit, status};
use crate::{
    DiscoveryReply, DiscoveryStatus, MAX_DHT_BOOTSTRAP, MAX_DHT_PEERS, tracker_peer_allowed,
};
use core::net::{Ipv4Addr, SocketAddrV4};

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Endpoint {
    address: u32,
    port: u32,
}

#[derive(Default)]
#[repr(C)]
struct Status {
    sent: u64,
    dropped: u64,
    running: u32,
    read_only: u32,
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
    assert!(size_of::<Endpoint>() == 8);
    assert!(size_of::<Status>() == 40);
    assert!(size_of::<Reply>() == 1048);
};

// SAFETY: The bridge catches all C++ exceptions. All inputs are borrowed
// only during the call and all outputs are exclusive, initialized records.
unsafe extern "C" {
    fn ito_lt_dht_open(
        local: u32,
        nodes: *const Endpoint,
        count: u32,
        read_only: u32,
        session: *mut u64,
    ) -> u32;
    fn ito_lt_dht_inspect(session: u64, output: *mut Status) -> u32;
    fn ito_lt_dht_query(session: u64, topic: *const u8, length: u32, port: u32) -> u32;
    fn ito_lt_dht_poll(session: u64, output: *mut Reply) -> u32;
    fn ito_lt_dht_close(session: u64) -> u32;
}

pub(crate) struct Handle(Option<NonZeroU64>);

impl Handle {
    pub(crate) fn open(
        local: Ipv4Addr,
        nodes: &[SocketAddrV4],
        read_only: bool,
    ) -> Result<Self, NativeError> {
        check_abi()?;
        let count = limit(nodes.len(), MAX_DHT_BOOTSTRAP)?;
        let mut raw = [Endpoint::default(); MAX_DHT_BOOTSTRAP];
        for (entry, peer) in raw.iter_mut().zip(nodes) {
            *entry = Endpoint {
                address: peer.ip().to_bits(),
                port: u32::from(peer.port()),
            };
        }
        let mut token = 0;
        // SAFETY: count fits the initialized stack array, independent of the token.
        status(unsafe {
            ito_lt_dht_open(
                local.to_bits(),
                raw.as_ptr(),
                count,
                read_only.into(),
                &mut token,
            )
        })?;
        Ok(Self(Some(
            NonZeroU64::new(token).ok_or(NativeError::Protocol)?,
        )))
    }

    fn token(&self) -> Result<u64, NativeError> {
        self.0.map(NonZeroU64::get).ok_or(NativeError::Stale)
    }

    pub(crate) fn inspect(&self) -> Result<DiscoveryStatus, NativeError> {
        let mut output = Status::default();
        // SAFETY: The output is uniquely borrowed and no pointers escape.
        status(unsafe { ito_lt_dht_inspect(self.token()?, &mut output) })?;
        let port = u16::try_from(output.port).map_err(|_| NativeError::Protocol)?;
        if output.reserved != 0
            || output.read_only > 1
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
            read_only: output.read_only != 0,
            port,
            sent: output.sent,
            dropped: output.dropped,
            lost: output.lost != 0,
        })
    }

    pub(crate) fn query(&mut self, topic: [u8; 20], port: u16) -> Result<(), NativeError> {
        // SAFETY: The fixed array remains live until the synchronous copy.
        status(unsafe { ito_lt_dht_query(self.token()?, topic.as_ptr(), 20, port.into()) })
    }

    pub(crate) fn poll(&mut self) -> Result<Option<DiscoveryReply>, NativeError> {
        let mut output = Reply {
            topic: [0; 20],
            count: 0,
            peers: [Endpoint::default(); MAX_DHT_PEERS],
        };
        // SAFETY: Reply contains its entire fixed-capacity output array.
        status(unsafe { ito_lt_dht_poll(self.token()?, &mut output) })?;
        let entries = output
            .peers
            .get(..output.count as usize)
            .ok_or(NativeError::Protocol)?;
        if entries.is_empty() {
            return Ok(None);
        }
        if output.topic == [0; 20] {
            return Err(NativeError::Protocol);
        }
        let mut peers = Vec::with_capacity(entries.len());
        for entry in entries {
            let port = u16::try_from(entry.port).map_err(|_| NativeError::Protocol)?;
            let peer = SocketAddrV4::new(Ipv4Addr::from_bits(entry.address), port);
            if !tracker_peer_allowed(peer) || peers.contains(&peer) {
                return Err(NativeError::Protocol);
            }
            peers.push(peer);
        }
        Ok(Some(DiscoveryReply {
            topic: output.topic,
            peers,
        }))
    }

    pub(crate) fn close(mut self) -> Result<(), NativeError> {
        let token = self.0.take().ok_or(NativeError::Stale)?;
        // SAFETY: The token was removed, so Drop cannot close it again.
        status(unsafe { ito_lt_dht_close(token.get()) })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            // SAFETY: This owner holds the sole live session generation.
            let _ = unsafe { ito_lt_dht_close(token.get()) };
        }
    }
}
