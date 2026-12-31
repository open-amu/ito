//! The native owner receives only numeric candidates. Authentication,
//! announcement scheduling and source credentials remain outside the driver.

use super::{
    Libtorrent, Live, ManagedWrite, Mode, NetworkAction, NetworkCapabilities, NetworkCapability,
    Owner,
};
use crate::backend::{
    DriverError,
    delivery::{Registration, Source},
};
use ito_domain::{AddressScope, Download, ManifestId, SelectionKey, Session, SourcePrivacy};
use ito_lt_sys::{PeerAdmission, PeerOrigin, TorrentSlot};
use ito_ports::{
    network::{
        MAX_TRACKER_PEERS, TrackerDriver, TrackerError, TrackerIdentity, TrackerProtocol,
        TrackerSlot,
    },
    store::History,
};
use std::net::SocketAddr;

#[cfg(test)]
mod tests;

mod private;
mod registration;
pub(in crate::backend::transfer) use private::PrivateTracker;

impl<W: ManagedWrite> TrackerDriver for Libtorrent<W> {
    fn tracker_identity(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<TrackerIdentity, TrackerError> {
        if !self.mode.tracked() {
            return Err(TrackerError::Forbidden);
        }
        let mode = self.mode;
        let action = action.clone();
        self.call(move |owner| {
            let (live, _) = owner.authorized(mode, &action, selection)?;
            let identity = live
                .native
                .tracker_identity()
                .map_err(|_| TrackerError::Unavailable)?;
            Ok(TrackerIdentity {
                families: live.ingress.families(action.settings()),
                proxy: live.proxy,
                port: live.ingress.port(),
                info_hash: identity.info_hash,
                peer_id: identity.peer_id,
                key: identity.key,
                uploaded: identity.uploaded,
                downloaded: identity.downloaded,
                left: identity.left,
            })
        })
        .map_err(|_| TrackerError::Unavailable)?
    }

    fn select_private_tracker(
        &self,
        action: &NetworkAction,
        slot: TrackerSlot,
    ) -> Result<(), TrackerError> {
        let action = action.clone();
        self.call(move |owner| owner.select_private_tracker(&action, slot))
            .map_err(|_| TrackerError::Unavailable)?
    }

    fn private_tracker_failed(&self, action: &NetworkAction, slot: TrackerSlot) {
        let action = action.clone();
        let _ = self.call(move |owner| owner.private_tracker_failed(&action, slot));
    }

    fn connect_peers(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
        origin: TrackerProtocol,
        peers: &[SocketAddr],
    ) -> Result<(), TrackerError> {
        if peers.len() > MAX_TRACKER_PEERS {
            return Err(TrackerError::Limit);
        }
        let (feature, source) = match origin {
            TrackerProtocol::Http => (NetworkCapability::HttpTracker, PeerOrigin::Http),
            TrackerProtocol::Https => (NetworkCapability::HttpsTracker, PeerOrigin::Https),
            TrackerProtocol::Udp => (NetworkCapability::UdpTracker, PeerOrigin::Udp),
        };
        if !self.mode.tracked() || !action.settings().capabilities().contains(feature) {
            return Err(TrackerError::Forbidden);
        }
        if !peers.iter().copied().all(AddressScope::public_peer) {
            return Err(TrackerError::Invalid);
        }
        if peers.iter().any(SocketAddr::is_ipv6)
            && (!action
                .settings()
                .capabilities()
                .contains(NetworkCapability::Ipv6)
                || self.proxy.is_some()
                || origin == TrackerProtocol::Udp)
        {
            return Err(TrackerError::Forbidden);
        }
        let mode = self.mode;
        let action = action.clone();
        let peers = peers.to_vec();
        self.call(move |owner| {
            let (live, transferring) = owner.authorized(mode, &action, selection)?;
            if !transferring {
                return Err(TrackerError::Cancelled);
            }
            if !peers
                .iter()
                .all(|peer| live.ingress.families(action.settings()).allows(*peer))
            {
                return Err(TrackerError::Forbidden);
            }
            if peers.is_empty() {
                return Ok(());
            }
            match live.native.connect_peers(source, &peers) {
                Ok(PeerAdmission::Accepted) => {
                    live.candidates.remember(action.sequence, source, &peers);
                    Ok(())
                }
                Ok(PeerAdmission::Full) => Err(TrackerError::Limit),
                Err(_) => Err(TrackerError::Unavailable),
            }
        })
        .map_err(|_| TrackerError::Unavailable)?
    }
}

impl<W: ManagedWrite> Owner<W> {
    fn authorized(
        &mut self,
        mode: Mode,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<(&mut Live<W>, bool), TrackerError> {
        if !self.allows_transport() {
            return Err(TrackerError::Cancelled);
        }
        let live = self.transport(action).ok_or(TrackerError::Forbidden)?;
        if !live.route.authorizes(action) || !live.permits_policy(mode, action) {
            return Err(TrackerError::Forbidden);
        }
        let caps = action.settings().capabilities();
        if !caps.contains(NetworkCapability::HttpTracker)
            && !caps.contains(NetworkCapability::HttpsTracker)
            && !caps.contains(NetworkCapability::UdpTracker)
        {
            return Err(TrackerError::Forbidden);
        }
        let snapshot = live.pump().map_err(|_| TrackerError::Unavailable)?;
        if !live.selected(selection, &snapshot) || snapshot.paused || snapshot.needs_recheck {
            return Err(TrackerError::Cancelled);
        }
        if !live
            .measure(mode)
            .is_ok_and(|(settings, _)| settings == action.settings())
        {
            let _ = live.withdraw_transport();
            return Err(TrackerError::Unavailable);
        }
        Ok((live, snapshot.transferring))
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn permits_policy(&self, mode: Mode, action: &NetworkAction) -> bool {
        let caps = action.settings().capabilities();
        match mode {
            Mode::Loopback => false,
            Mode::Metainfo => caps == Libtorrent::<W>::transport_capabilities(),
            Mode::Trackers(privacy) => {
                let supported = if caps.contains(NetworkCapability::Proxy) {
                    Libtorrent::<W>::proxy_capabilities(privacy)
                } else if privacy == SourcePrivacy::Private {
                    Libtorrent::<W>::site_capabilities()
                } else {
                    Libtorrent::<W>::discovery_capabilities()
                };
                self.has_selection()
                    && mode.accepts(action.context.privacy)
                    && (caps.contains(NetworkCapability::OutboundTcp)
                        || caps.contains(NetworkCapability::Listen))
                    && NetworkCapability::ALL.into_iter().all(|feature| {
                        !caps.contains(feature)
                            || supported.contains(feature)
                            || (caps.contains(NetworkCapability::Listen)
                                && super::ingress::extension(feature))
                    })
            }
        }
    }
}
