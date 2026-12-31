//! Only the concrete, redirect-free client receives a decrypted tracker.
//! The runtime selects a sealed slot, never a URL or an arbitrary callback.

use crate::Vault;
use ito_ports::{
    network::{
        Announce, TrackerClient, TrackerError, TrackerProtocol, TrackerReply, TrackerSources,
    },
    sources::{SourceError, SourceKind},
};
use ito_tracker::Client;
use std::num::NonZeroU16;
use zeroize::Zeroizing;

/// A short-lived host adapter. Drop after the current worker returns.
pub struct Trackers<'a> {
    vault: &'a Vault<'a>,
    transport: &'a Client,
}

impl<'k> Vault<'k> {
    /// Authenticate a live batch before proposing slots for discovery. Only
    /// one-based ordinals and protocols leave the vault. Unlock missing keys
    /// before retrying. No socket opens and each send must recheck authority.
    pub fn tracker_protocols(
        &self,
        sources: TrackerSources<'_>,
    ) -> Result<Vec<(NonZeroU16, TrackerProtocol)>, SourceError> {
        let mut slots = Vec::new();
        self.verify_trackers(sources, |ordinal, text| {
            slots.push(NonZeroU16::new(ordinal).zip(protocol(text)));
        })?;
        slots
            .into_iter()
            .collect::<Option<_>>()
            .ok_or(SourceError::Invalid)
    }

    fn verify_trackers(
        &self,
        sources: TrackerSources<'_>,
        mut visit: impl FnMut(u16, &str),
    ) -> Result<(), SourceError> {
        let (batch, manifest) = match sources {
            TrackerSources::Initial(list) => (list, None),
            TrackerSources::Metadata(meta) => (meta.sources(), Some(meta.manifest_id())),
        };
        self.verify_each(batch, manifest, |context, text| {
            if context.kind == SourceKind::Tracker {
                visit(context.ordinal, text);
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
        let verified = self.vault.verify_trackers(sources, |position, text| {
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

fn protocol(text: &str) -> Option<TrackerProtocol> {
    let (scheme, _) = text.split_once("://")?;
    [
        ("http", TrackerProtocol::Http),
        ("https", TrackerProtocol::Https),
        ("udp", TrackerProtocol::Udp),
    ]
    .into_iter()
    .find_map(|(name, protocol)| scheme.eq_ignore_ascii_case(name).then_some(protocol))
}
