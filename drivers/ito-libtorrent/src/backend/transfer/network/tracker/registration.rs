//! Registration fixes the verified privacy class for the life of the worker.

use super::{
    Download, DriverError, History, Libtorrent, ManagedWrite, ManifestId, Mode,
    NetworkCapabilities, NetworkCapability, Registration, Session, Source, SourcePrivacy,
    TorrentSlot,
};
use crate::backend::admission_metadata;

impl Mode {
    pub(in crate::backend) fn tracked(self) -> bool {
        matches!(self, Self::Trackers(_))
    }

    pub(in crate::backend::transfer::network) fn accepts(self, privacy: SourcePrivacy) -> bool {
        match self {
            Self::Metainfo => true,
            Self::Trackers(registered) => privacy == registered,
            Self::Loopback => false,
        }
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    pub(in crate::backend) fn registering(&self) -> Result<bool, DriverError> {
        self.call(|owner| !owner.shutdown.fenced() && owner.lifetime.registering())
    }

    /// Reserve a closed worker for authenticated public v1, v2 or hybrid metainfo.
    /// No peer is admitted until selection and route are independently observed.
    pub fn with_trackers(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        metadata: Vec<u8>,
        queue_limit: usize,
    ) -> Result<Self, DriverError> {
        let metadata =
            admission_metadata(metadata, queue_limit, ito_lt_sys::validate_tracker_metainfo)?;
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
        let metadata =
            admission_metadata(metadata, queue_limit, ito_lt_sys::validate_private_metainfo)?;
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

    /// Pin both tracker and peer traffic to one dedicated SOCKS5 service.
    /// No listener, DHT, UDP or direct fallback may share this instance.
    pub fn with_proxy(
        mut self,
        proxy: ito_ports::network::ProxyEndpoint,
    ) -> Result<Self, DriverError> {
        if !self.mode.tracked()
            || self.listener.current().is_some()
            || !self.registering()?
            || self.discovery.is_some()
            || self.proxy.is_some()
        {
            return Err(DriverError::Unauthorized);
        }
        self.proxy = Some(proxy);
        Ok(self)
    }
    pub(in crate::backend) fn proxy_capabilities(privacy: SourcePrivacy) -> NetworkCapabilities {
        use NetworkCapability::{HttpTracker, HttpsTracker, OutboundTcp, Proxy};
        if privacy == SourcePrivacy::Private {
            [OutboundTcp, HttpsTracker, Proxy].into()
        } else {
            [OutboundTcp, HttpTracker, HttpsTracker, Proxy].into()
        }
    }

    /// Only the site HTTPS tracker may introduce private peers.
    pub fn site_capabilities() -> NetworkCapabilities {
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::Ipv6,
            NetworkCapability::HttpsTracker,
        ]
        .into()
    }

    /// The host contacts each approved tracker outside the native owner.
    pub fn tracker_capabilities() -> NetworkCapabilities {
        use NetworkCapability::{HttpTracker, HttpsTracker, Ipv6, OutboundTcp, UdpTracker};
        [OutboundTcp, Ipv6, HttpTracker, HttpsTracker, UdpTracker].into()
    }
}
