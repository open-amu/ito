//! Peer authority is supplied out of band. A magnet may identify content
//! but cannot choose a socket, tracker, web seed or file path.

mod swarm;
pub use swarm::LoopbackSwarm;

use super::{
    DriverError, Libtorrent, Result,
    delivery::{Registration, Source},
};
use ito_domain::{Download, ManifestId, Session};
use ito_lt_sys::TorrentSlot;
use ito_ports::{files::ManagedWrite, store::History};
use std::num::NonZeroU16;

/// A host-authorized peer at 127.0.0.1, valid for a single registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopbackPeer(NonZeroU16);

impl LoopbackPeer {
    /// Reject the wildcard port. No DNS lookup or address parsing is involved.
    pub fn new(port: u16) -> Option<Self> {
        NonZeroU16::new(port).map(Self)
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Reserve one worker with an alert threshold of 1..=1024. The host
    /// binds the authenticated hash-only magnet (up to 4096 bytes) to this
    /// download. Dispatch validates the URI before discovery can connect.
    /// Payload requires a separate [Self::start_transfer] after selection.
    pub fn from_magnet(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        magnet: String,
        peer: LoopbackPeer,
        queue_limit: usize,
    ) -> Result<Self> {
        if !ito_lt_sys::validate_topics(&magnet) {
            return Err(DriverError::Invalid);
        }
        let slot = TorrentSlot::reserve_loopback(queue_limit, peer.0)?;
        Self::spawn(
            session,
            history,
            Registration::new(download, manifest, Source::LoopbackMagnet(magnet), slot),
        )
    }
}
