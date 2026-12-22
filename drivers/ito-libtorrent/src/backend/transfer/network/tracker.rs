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
    network::{MAX_TRACKER_PEERS, TrackerDriver, TrackerError, TrackerIdentity, TrackerProtocol},
    store::History,
};
use std::net::SocketAddrV4;

#[cfg(test)]
mod tests;

impl<W: ManagedWrite> Libtorrent<W> {
    /// Reserve a closed worker for authenticated public v1 or hybrid metainfo.
    /// No peer is admitted until selection and route are independently observed.
    pub fn with_trackers(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        metadata: Vec<u8>,
        queue_limit: usize,
    ) -> Result<Self, DriverError> {
        if !(1..=1024).contains(&queue_limit) || !ito_lt_sys::validate_tracker_metainfo(&metadata) {
            return Err(DriverError::Invalid);
        }
        let slot = TorrentSlot::reserve_trackers(queue_limit)?;
        Self::spawn(
            session,
            history,
            Registration::new(download, manifest, Source::TrackerMetainfo(metadata), slot),
        )
    }

    /// The host, not libtorrent, contacts the approved HTTP and UDP trackers.
    pub fn tracker_capabilities() -> NetworkCapabilities {
        use NetworkCapability::{HttpTracker, OutboundTcp, UdpTracker};
        [OutboundTcp, HttpTracker, UdpTracker].into()
    }
}

impl<W: ManagedWrite> TrackerDriver for Libtorrent<W> {
    fn tracker_identity(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<TrackerIdentity, TrackerError> {
        if self.mode != Mode::Trackers {
            return Err(TrackerError::Forbidden);
        }
        let action = action.clone();
        self.call(move |owner| {
            let (live, _) = owner.authorized(&action, selection)?;
            let identity = live
                .native
                .tracker_identity()
                .map_err(|_| TrackerError::Unavailable)?;
            Ok(TrackerIdentity {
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

    fn connect_peers(
        &self,
        action: &NetworkAction,
        selection: SelectionKey,
        origin: TrackerProtocol,
        peers: &[SocketAddrV4],
    ) -> Result<(), TrackerError> {
        if peers.len() > MAX_TRACKER_PEERS {
            return Err(TrackerError::Limit);
        }
        let (feature, source) = match origin {
            TrackerProtocol::Http => (NetworkCapability::HttpTracker, PeerOrigin::Http),
            TrackerProtocol::Https => return Err(TrackerError::Forbidden),
            TrackerProtocol::Udp => (NetworkCapability::UdpTracker, PeerOrigin::Udp),
        };
        if self.mode != Mode::Trackers || !action.settings().capabilities().contains(feature) {
            return Err(TrackerError::Forbidden);
        }
        if peers.iter().any(|peer| {
            peer.port() < 1024
                || AddressScope::classify((*peer.ip()).into()) != AddressScope::Global
        }) {
            return Err(TrackerError::Invalid);
        }
        let action = action.clone();
        let peers = peers.to_vec();
        self.call(move |owner| {
            let (live, transferring) = owner.authorized(&action, selection)?;
            if !transferring {
                return Err(TrackerError::Cancelled);
            }
            if peers.is_empty() {
                return Ok(());
            }
            match live.native.connect_peers(source, &peers) {
                Ok(PeerAdmission::Accepted) => Ok(()),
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
        action: &NetworkAction,
        selection: SelectionKey,
    ) -> Result<(&mut Live<W>, bool), TrackerError> {
        if !self.allows_transport() {
            return Err(TrackerError::Cancelled);
        }
        let live = self.transport(action).ok_or(TrackerError::Forbidden)?;
        if !live.route.authorizes(action) || !live.permits_policy(Mode::Trackers, action) {
            return Err(TrackerError::Forbidden);
        }
        let caps = action.settings().capabilities();
        if !caps.contains(NetworkCapability::HttpTracker)
            && !caps.contains(NetworkCapability::UdpTracker)
        {
            return Err(TrackerError::Forbidden);
        }
        let snapshot = live.pump().map_err(|_| TrackerError::Unavailable)?;
        if !live.selected(selection, &snapshot) || snapshot.paused || snapshot.needs_recheck {
            return Err(TrackerError::Cancelled);
        }
        if !live
            .measure(Mode::Trackers)
            .is_some_and(|(settings, _)| settings == action.settings())
        {
            let _ = live.withdraw_transport();
            return Err(TrackerError::Unavailable);
        }
        Ok((live, snapshot.transferring))
    }
}

impl Mode {
    pub(super) fn accepts(self, privacy: SourcePrivacy) -> bool {
        match self {
            Self::Metainfo => true,
            Self::Trackers => privacy == SourcePrivacy::Public,
            Self::Loopback => false,
        }
    }
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn permits_policy(&self, mode: Mode, action: &NetworkAction) -> bool {
        let caps = action.settings().capabilities();
        match mode {
            Mode::Loopback => false,
            Mode::Metainfo => caps == Libtorrent::<W>::transport_capabilities(),
            Mode::Trackers => {
                self.has_selection()
                    && mode.accepts(action.context.privacy)
                    && caps.contains(NetworkCapability::OutboundTcp)
                    && caps.intersect(Libtorrent::<W>::tracker_capabilities()) == caps
            }
        }
    }
}
