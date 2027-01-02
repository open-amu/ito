//! Only the concrete, redirect-free client receives a decrypted tracker.
//! The runtime selects a sealed slot, never a URL or an arbitrary callback.

use crate::Vault;
use hmac::{Hmac, Mac};
use ito_ports::{
    network::{
        Announce, TrackerClient, TrackerError, TrackerKey, TrackerProtocol, TrackerReply,
        TrackerSources,
    },
    sources::{SourceError, SourceKind},
};
use ito_tracker::Client;
use sha2::Sha256;
use std::{fmt, num::NonZeroU16};
use zeroize::Zeroizing;

/// An authenticated tracker slot. A domain grants no authority to send.
#[derive(Clone, Eq, PartialEq)]
pub struct TrackerSite {
    /// One-based position in the entire source batch, including non-trackers.
    pub ordinal: NonZeroU16,
    /// Lowercase DNS name without a final dot. Empty for a literal address
    /// or a single label. Never contains a port or request target.
    pub domain: String,
    /// Protocol recorded on this slot, independent of current route policy.
    pub protocol: TrackerProtocol,
    /// In-memory correspondence across edits. Never persist it or show it
    /// to the user. The host still has to verify the batch at send time.
    pub key: TrackerKey,
}

impl fmt::Debug for TrackerSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrackerSite")
            .field("ordinal", &self.ordinal)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

/// A short-lived host adapter. Drop after the current worker returns.
pub struct Trackers<'a> {
    vault: &'a Vault<'a>,
    transport: &'a Client,
}

// The replay commitment covers exact input spelling. The volatile clock
// instead follows the same destination and encoded request target, even
// across resealing, a new ordinal or a different protocol spelling.
fn site(address: &Hmac<Sha256>, ordinal: u16, text: &str) -> Option<TrackerSite> {
    let (domain, protocol, spelling) = ito_tracker::tracker_site(text).ok()?;
    let mut tag = address.clone();
    if let Some(origin) = spelling {
        tag.update(match protocol {
            TrackerProtocol::Http => b"http\0",
            TrackerProtocol::Https => b"https\0",
            TrackerProtocol::Udp => b"udp\0",
        });
        let host = text.get(origin.host())?;
        tag.update(host.to_ascii_lowercase().as_bytes());
        tag.update(&[0]);
        tag.update(&origin.port().to_be_bytes());
        let (prefix, target, suffix) = origin.target();
        tag.update(prefix.as_bytes());
        tag.update(text.get(target)?.as_bytes());
        tag.update(suffix.as_bytes());
    } else {
        // Retain the identity of an unsupported slot without making it
        // equivalent to any origin accepted by the transport.
        tag.update(text.as_bytes());
    }
    Some(TrackerSite {
        ordinal: NonZeroU16::new(ordinal)?,
        domain: domain.to_ascii_lowercase(),
        protocol,
        key: TrackerKey::new(tag.finalize().into_bytes().into()),
    })
}

impl<'k> Vault<'k> {
    /// Read domains from one fully authenticated initial or metadata batch.
    /// No results escape if a later slot or the replay tag fails. Unlock
    /// missing keys before retrying. Each send must recheck authority.
    pub fn tracker_sites(
        &self,
        sources: TrackerSources<'_>,
    ) -> Result<Vec<TrackerSite>, SourceError> {
        let mut sites = Vec::new();
        self.verify_trackers(sources, |ordinal, text, address| {
            sites.push(site(address, ordinal, text));
        })?;
        sites
            .into_iter()
            .collect::<Option<_>>()
            .ok_or(SourceError::Invalid)
    }

    fn verify_trackers(
        &self,
        sources: TrackerSources<'_>,
        mut visit: impl FnMut(u16, &str, &Hmac<Sha256>),
    ) -> Result<(), SourceError> {
        let (batch, manifest) = match sources {
            TrackerSources::Initial(list) => (list, None),
            TrackerSources::Metadata(meta) => (meta.sources(), Some(meta.manifest_id())),
        };
        self.verify_each(batch, manifest, |context, text, address| {
            if context.kind == SourceKind::Tracker {
                visit(context.ordinal, text, address);
            }
        })
    }

    /// Use one profile's keys with its bounded, explicitly configured transport.
    pub fn trackers<'a>(&'a self, transport: &'a Client) -> Trackers<'a> {
        Trackers {
            vault: self,
            transport,
        }
    }
}

impl TrackerClient for Trackers<'_> {
    fn announce(
        &self,
        sources: TrackerSources<'_>,
        ordinal: u16,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        if !current() {
            return Err(TrackerError::Cancelled);
        }
        let mut selected = None;
        let verified = self.vault.verify_trackers(sources, |position, text, _| {
            if position == ordinal {
                selected = Some(Zeroizing::new(text.to_owned()));
            }
        });
        // A late provider failure cannot mark a withdrawn route as locked.
        if !current() {
            return Err(TrackerError::Cancelled);
        }
        verified.map_err(|error| match error {
            SourceError::KeyUnavailable => TrackerError::KeyUnavailable,
            SourceError::Invalid | SourceError::ProtectionFailed => TrackerError::Forbidden,
            SourceError::Limit => TrackerError::Limit,
        })?;
        let endpoint = selected.ok_or(TrackerError::Invalid)?;
        self.transport.announce(&endpoint, request, current)
    }
}
