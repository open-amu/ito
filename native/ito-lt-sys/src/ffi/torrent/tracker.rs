//! The ABI copies numeric address octets in network order, never platform socket
//! structures. Invalid outputs cannot release the host's publication barrier.

mod listener;
mod readback;

use super::{
    MAX_QUEUE, NativeError, NonZeroU64, Torrent, check_abi, limit, status, transport::Actual,
};
use crate::{PeerAdmission, PeerOrigin, TrackerIdentity, TrackerPolicy, TrackerRoute, Transport};
use crate::{TransferCounts, ffi::endpoint::Endpoint};
use core::net::SocketAddr;
use listener::Listener;

const MAX_BATCH: usize = 128;
const ROSTER_FULL: u32 = 6;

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
    fn ito_lt_torrent_discard_candidates(session: u64, origin: u32) -> u32;
    fn ito_lt_tracker_peer_allowed(peer: Endpoint) -> u32;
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
        let (count, download, upload) = super::transport::encode(transport);
        let bits = u32::from(policy.http)
            | (u32::from(policy.udp) << 1)
            | (u32::from(policy.https) << 2)
            | (u32::from(policy.dht) << 3)
            | (u32::from(policy.pex) << 4)
            | (u32::from(policy.multicast) << 5)
            | (u32::from(policy.outbound_ipv6) << 7);
        if let Some(listener) = policy.listener {
            if policy.proxy_port.is_some() || policy.outbound_ipv6 {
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

    pub(crate) fn tracker_peer_allowed(peer: SocketAddr) -> bool {
        let Ok(raw) = Endpoint::new(peer) else {
            return false;
        };
        // SAFETY: Pure numeric classification with no side effects or pointers.
        check_abi().is_ok() && unsafe { ito_lt_tracker_peer_allowed(raw) == 1 }
    }

    pub(crate) fn connect_peers(
        &mut self,
        origin: PeerOrigin,
        peers: &[SocketAddr],
    ) -> Result<PeerAdmission, NativeError> {
        let count = limit(peers.len(), MAX_BATCH)?;
        let mut raw = [Endpoint::default(); MAX_BATCH];
        for (slot, peer) in raw.iter_mut().zip(peers) {
            *slot = Endpoint::new(*peer)?;
        }
        let source = source_bit(origin);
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

    pub(crate) fn discard_candidates(&mut self, origin: PeerOrigin) -> Result<(), NativeError> {
        // SAFETY: The owned handle and a single protocol bit cross by value.
        status(unsafe { ito_lt_torrent_discard_candidates(self.0.get(), source_bit(origin)) })
    }
}

fn source_bit(origin: PeerOrigin) -> u32 {
    match origin {
        PeerOrigin::Http => 1,
        PeerOrigin::Udp => 2,
        PeerOrigin::Https => 4,
        PeerOrigin::Dht => 8,
        PeerOrigin::Pex => 16,
        PeerOrigin::Multicast => 32,
    }
}

#[cfg(test)]
mod tests;
