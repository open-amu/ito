//! A controlled swarm has a closed peer list. Discovery may narrow the
//! host's list but cannot add endpoints or change the authorized topic.

#[cfg(test)]
mod tests;
mod tracker;

use super::{DriverError, Libtorrent, Result};
use crate::backend::{
    attachment::Attachment,
    delivery::{Registration, Source},
};
use ito_domain::{Binding, Download, ManifestId, NetworkLimits, Session};
use ito_lt_sys::{SwarmStatus, TorrentSlot};
use ito_ports::{files::ManagedWrite, store::History};
use std::num::NonZeroU16;

const MAX_PEERS: usize = 8;

/// A one-registration permit for TCP (encrypted by default) on 127.0.0.1. Inbound
/// listeners bind an ephemeral local port. Neither direction can discover
/// public peers. Closing the driver releases the listener and all connections.
///
/// ```
/// use ito_libtorrent::LoopbackSwarm;
/// let permit = LoopbackSwarm::new(&[5001, 5002], 65536, 16384).expect("permit");
/// ```
/// ```compile_fail
/// use ito_libtorrent::LoopbackSwarm;
/// let mut permit = LoopbackSwarm::new(&[5001, 5002], 65536, 16384).expect("permit");
/// permit.upload_limit = 0;
/// ```
pub struct LoopbackSwarm {
    ports: Vec<NonZeroU16>,
    topic: Option<[u8; 20]>,
    plaintext: bool,
    download_limit: u32,
    upload_limit: u32,
}

impl LoopbackSwarm {
    /// Authorize 1–8 distinct nonzero seed ports. Both per-session rate
    /// limits must be positive and at most [NetworkLimits::MAX_SESSION_RATE]
    /// bytes per second. This performs no I/O.
    pub fn new(ports: &[u16], download_limit: u32, upload_limit: u32) -> Result<Self> {
        if !(1..=MAX_PEERS).contains(&ports.len())
            || [download_limit, upload_limit]
                .iter()
                .any(|rate| !(1..=NetworkLimits::MAX_SESSION_RATE).contains(rate))
        {
            return Err(DriverError::Invalid);
        }
        let mut accepted = Vec::with_capacity(ports.len());
        for &port in ports {
            let port = NonZeroU16::new(port).ok_or(DriverError::Invalid)?;
            if accepted.contains(&port) {
                return Err(DriverError::Invalid);
            }
            accepted.push(port);
        }
        Ok(Self {
            ports: accepted,
            topic: None,
            plaintext: false,
            download_limit,
            upload_limit,
        })
    }

    /// Explicitly permit plaintext on the isolated loopback transport for
    /// comparison with a plaintext reference client. The seed allowlist
    /// and rate limits are identical to [Self::new]. No I/O occurs here.
    pub fn plaintext(ports: &[u16], download_limit: u32, upload_limit: u32) -> Result<Self> {
        Ok(Self {
            plaintext: true,
            ..Self::new(ports, download_limit, upload_limit)?
        })
    }

    /// Resolve a single authorized local tracker outside the driver thread.
    /// The controlled fixture accepts a compact IPv4 response with a fixed
    /// length. Reject redirects, extra endpoints and unbounded responses.
    /// This synchronous call owns one socket for up to three seconds. Retry
    /// [DriverError::Pending] with backoff. A refusal needs a new permission.
    pub fn announce(
        tracker_port: u16,
        allowed: &[u16],
        info_hash: [u8; 20],
        download_limit: u32,
        upload_limit: u32,
    ) -> Result<Self> {
        let registered = Self::new(allowed, download_limit, upload_limit)?;
        let peers = tracker::announce(tracker_port, info_hash)?;
        registered.restrict(info_hash, &peers)
    }

    fn restrict(self, topic: [u8; 20], ports: &[u16]) -> Result<Self> {
        let mut result = Self::new(ports, self.download_limit, self.upload_limit)?;
        if result.ports.iter().any(|port| !self.ports.contains(port)) {
            return Err(DriverError::Unauthorized);
        }
        result.topic = Some(topic);
        Ok(result)
    }

    fn check_topic(&self, magnet: &str) -> Result<()> {
        if !ito_lt_sys::validate_topics(magnet) {
            return Err(DriverError::Invalid);
        }
        let Some(topic) = self.topic else {
            return Ok(());
        };
        let leading = magnet
            .strip_prefix("magnet:?xt=urn:btih:")
            .or_else(|| magnet.strip_prefix("magnet:?xt=urn:btmh:1220"))
            .and_then(|s| s.get(..40))
            .ok_or(DriverError::Unauthorized)?;
        for (index, byte) in topic.iter().enumerate() {
            let start = index * 2;
            let pair = leading.get(start..start + 2).ok_or(DriverError::Invalid)?;
            if u8::from_str_radix(pair, 16).ok() != Some(*byte) {
                return Err(DriverError::Unauthorized);
            }
        }
        Ok(())
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Reserve a loopback-only session. Discovery, download and
    /// upload have separate grants. The URI may specify hashes only.
    pub fn from_swarm(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        magnet: String,
        swarm: LoopbackSwarm,
        queue_limit: usize,
    ) -> Result<Self> {
        swarm.check_topic(&magnet)?;
        let reserve = if swarm.plaintext {
            TorrentSlot::reserve_plaintext_swarm
        } else {
            TorrentSlot::reserve_swarm
        };
        let slot = reserve(
            queue_limit,
            &swarm.ports,
            swarm.download_limit,
            swarm.upload_limit,
        )?;
        Self::spawn(
            session,
            history,
            Registration::new(download, manifest, Source::LoopbackMagnet(magnet), slot),
        )
    }

    /// Inspect discovery or transfer on this exact lifetime without opening
    /// either gate. A zero port means the listener has not yet been observed.
    pub fn swarm(&self, binding: Binding) -> Result<SwarmStatus> {
        self.call(move |owner| {
            let native = match owner.lifetime.attachment(binding)? {
                Attachment::Discovery { native, .. } => native,
                Attachment::Ready(live) => return live.swarm(),
                Attachment::Failed(error) => return Err(*error),
            };
            Ok(native.swarm()?)
        })?
    }
}
