//! Registration fixes the verified privacy class for the life of the worker.

use super::{
    Download, DriverError, History, Libtorrent, ManagedWrite, ManifestId, NetworkCapabilities,
    NetworkCapability, Registration, Session, Source, SourcePrivacy, TorrentSlot,
};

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
            Registration::new(
                download,
                manifest,
                Source::TrackerMetainfo(metadata, SourcePrivacy::Public),
                slot,
            ),
        )
    }

    /// Reserve a site-only worker. Neither a public swarm nor an unverified
    /// host assertion can turn this registration into an open discovery path.
    pub fn with_private_trackers(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        metadata: Vec<u8>,
        queue_limit: usize,
    ) -> Result<Self, DriverError> {
        if !(1..=1024).contains(&queue_limit) || !ito_lt_sys::validate_private_metainfo(&metadata) {
            return Err(DriverError::Invalid);
        }
        let slot = TorrentSlot::reserve_trackers(queue_limit)?;
        Self::spawn(
            session,
            history,
            Registration::new(
                download,
                manifest,
                Source::TrackerMetainfo(metadata, SourcePrivacy::Private),
                slot,
            ),
        )
    }

    /// Only the site HTTPS tracker may introduce private peers.
    pub fn site_capabilities() -> NetworkCapabilities {
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpsTracker,
        ]
        .into()
    }

    /// The host contacts each approved tracker outside the native owner.
    pub fn tracker_capabilities() -> NetworkCapabilities {
        use NetworkCapability::{HttpTracker, HttpsTracker, OutboundTcp, UdpTracker};
        [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker].into()
    }
}
