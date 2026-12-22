//! The ABI copies numeric addresses in host order, never platform socket
//! structures. Invalid outputs cannot release the host's publication barrier.

mod listener;
use super::{
    MAX_QUEUE, NativeError, NonZeroU64, Torrent, check_abi, limit, status, transport::Actual,
};
use crate::TransferCounts;
use crate::{PeerAdmission, PeerOrigin, TrackerIdentity, TrackerPolicy, TrackerRoute, Transport};
use core::net::SocketAddrV4;
use listener::Listener;

const MAX: usize = 128;
const ROSTER_FULL: u32 = 6;

#[derive(Default, Clone, Copy)]
#[repr(C)]
struct Endpoint {
    address: u32,
    port: u32,
}

#[derive(Default)]
#[repr(C)]
struct Route {
    transport: Actual,
    protocols: u32,
    http: u32,
    udp: u32,
    https: u32,
    dht: u32,
    pex: u32,
    candidates: u32,
    proxy_port: u32,
    listener: Listener,
    counts: TransferCounts,
}

const _: () = {
    assert!(size_of::<Endpoint>() == 8);
    assert!(size_of::<Route>() == 104);
    assert!(size_of::<TrackerIdentity>() == 72);
};

// SAFETY: All declarations and C layouts match ito_lt.h. No pointer is
// retained beyond the synchronous call. C++ never unwinds across this ABI.
unsafe extern "C" {
    fn ito_lt_torrent_open_trackers(queue: u32, session: *mut u64) -> u32;
    fn ito_lt_torrent_tracker_route(
        session: u64,
        connections: u32,
        download: u32,
        upload: u32,
        protocols: u32,
    ) -> u32;
    fn ito_lt_torrent_proxy_route(
        session: u64,
        connections: u32,
        download: u32,
        upload: u32,
        protocols: u32,
        port: u32,
    ) -> u32;
    fn ito_lt_torrent_listen_route(
        session: u64,
        connections: u32,
        download: u32,
        upload: u32,
        protocols: u32,
        listener: Listener,
    ) -> u32;
    fn ito_lt_torrent_inspect_route(session: u64, route: *mut Route) -> u32;
    fn ito_lt_torrent_tracker_identity(session: u64, identity: *mut TrackerIdentity) -> u32;
    fn ito_lt_torrent_connect_peers(
        session: u64,
        origin: u32,
        peers: *const Endpoint,
        count: u32,
    ) -> u32;
    fn ito_lt_tracker_peer_allowed(address: u32, port: u32) -> u32;
}

impl Route {
    fn decode(self) -> Result<TrackerRoute, NativeError> {
        let transport = self.transport.decode()?;
        let policy = TrackerPolicy {
            http: self.protocols & 1 != 0,
            udp: self.protocols & 2 != 0,
            https: self.protocols & 4 != 0,
            dht: self.protocols & 8 != 0,
            pex: self.protocols & 16 != 0,
            listener: self.listener.decode(self.protocols)?,
            multicast: self.protocols & 32 != 0,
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
        if self.protocols > 127
            || (self.protocols != 0 && transport == Transport::CLOSED)
            || (self.protocols == 0 && self.candidates != 0)
            || (self.http > 0 && !policy.http)
            || (self.udp > 0 && !policy.udp)
            || (self.https > 0 && !policy.https)
            || (self.dht > 0 && !policy.dht)
            || (self.pex > 0 && !policy.pex)
            || self.candidates > MAX as u32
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

impl Torrent {
    pub(crate) fn open_trackers(queue: usize) -> Result<Self, NativeError> {
        check_abi()?;
        let queue = limit(queue, MAX_QUEUE)?;
        let mut handle = 0;
        // SAFETY: The unique integer output lives through this call.
        status(unsafe { ito_lt_torrent_open_trackers(queue, &mut handle) })?;
        NonZeroU64::new(handle)
            .map(Self)
            .ok_or(NativeError::Protocol)
    }

    pub(crate) fn configure_trackers(
        &mut self,
        transport: Transport,
        policy: TrackerPolicy,
    ) -> Result<(), NativeError> {
        let (count, download, upload) = transport.limits().unwrap_or_default();
        let bits = u32::from(policy.http)
            | (u32::from(policy.udp) << 1)
            | (u32::from(policy.https) << 2)
            | (u32::from(policy.dht) << 3)
            | (u32::from(policy.pex) << 4)
            | (u32::from(policy.multicast) << 5);
        if let Some(listener) = policy.listener {
            if policy.proxy_port.is_some() {
                return Err(NativeError::Invalid);
            }
            let grant = Listener::encode(listener)?;
            // SAFETY: Fixed-width values are copied into the synchronous call.
            return status(unsafe {
                ito_lt_torrent_listen_route(self.0.get(), count, download, upload, bits, grant)
            });
        }
        // SAFETY: Only checked integers and the owned token cross by value.
        status(unsafe {
            match policy.proxy_port {
                None => ito_lt_torrent_tracker_route(self.0.get(), count, download, upload, bits),
                Some(port) => ito_lt_torrent_proxy_route(
                    self.0.get(),
                    count,
                    download,
                    upload,
                    bits,
                    port.get().into(),
                ),
            }
        })
    }

    pub(crate) fn inspect_route(&mut self) -> Result<TrackerRoute, NativeError> {
        let mut raw = Route {
            protocols: u32::MAX,
            ..Route::default()
        };
        // SAFETY: The aligned, initialized output is exclusively borrowed until return.
        status(unsafe { ito_lt_torrent_inspect_route(self.0.get(), &mut raw) })?;
        raw.decode()
    }

    pub(crate) fn tracker_identity(&mut self) -> Result<TrackerIdentity, NativeError> {
        let mut raw = TrackerIdentity {
            reserved: u32::MAX,
            ..TrackerIdentity::default()
        };
        // SAFETY: This uniquely borrowed output has the exact C layout.
        status(unsafe { ito_lt_torrent_tracker_identity(self.0.get(), &mut raw) })?;
        if raw.reserved != 0 || !raw.peer_id.starts_with(b"-IT0100-") {
            return Err(NativeError::Protocol);
        }
        Ok(raw)
    }

    pub(crate) fn tracker_peer_allowed(peer: SocketAddrV4) -> bool {
        // SAFETY: Pure numeric classification with no side effects or pointers.
        check_abi().is_ok()
            && unsafe { ito_lt_tracker_peer_allowed(peer.ip().to_bits(), peer.port().into()) == 1 }
    }

    pub(crate) fn connect_peers(
        &mut self,
        origin: PeerOrigin,
        peers: &[SocketAddrV4],
    ) -> Result<PeerAdmission, NativeError> {
        let count = limit(peers.len(), MAX)?;
        let mut raw = [Endpoint::default(); MAX];
        for (slot, peer) in raw.iter_mut().zip(peers) {
            slot.address = peer.ip().to_bits();
            slot.port = peer.port().into();
        }
        let source = match origin {
            PeerOrigin::Http => 1,
            PeerOrigin::Udp => 2,
            PeerOrigin::Https => 4,
            PeerOrigin::Dht => 8,
            PeerOrigin::Pex => 16,
            PeerOrigin::Multicast => 32,
        };
        // SAFETY: Count is in bounds. The initialized slice remains live and
        // immutable until the native owner has copied every endpoint.
        let code =
            unsafe { ito_lt_torrent_connect_peers(self.0.get(), source, raw.as_ptr(), count) };
        if code == ROSTER_FULL {
            return Ok(PeerAdmission::Full);
        }
        status(code)?;
        Ok(PeerAdmission::Accepted)
    }
}

#[cfg(test)]
mod tests;
