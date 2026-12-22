//! Only the concrete, redirect-free client receives a decrypted tracker.
//! The runtime selects a sealed slot, never a URL or an arbitrary callback.

use crate::Vault;
use ito_ports::{
    network::{Announce, TrackerClient, TrackerError, TrackerReply, TrackerSources},
    sources::{SourceError, SourceKind},
};
use ito_tracker::Client;
use zeroize::Zeroizing;

/// A short-lived host adapter. Drop after the current worker returns.
pub struct Trackers<'a> {
    vault: &'a Vault<'a>,
    transport: &'a Client,
}

impl<'k> Vault<'k> {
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
        let (batch, manifest) = match sources {
            TrackerSources::Initial(list) => (list, None),
            TrackerSources::Metadata(meta) => (meta.sources(), Some(meta.manifest_id())),
        };
        if !current() {
            return Err(TrackerError::Cancelled);
        }
        let mut selected = None;
        self.vault
            .verify_each(batch, manifest, |context, text| {
                if context.ordinal == ordinal && context.kind == SourceKind::Tracker {
                    selected = Some(Zeroizing::new(text.to_owned()));
                }
            })
            .map_err(|error| match error {
                SourceError::KeyUnavailable => TrackerError::KeyUnavailable,
                SourceError::Invalid | SourceError::ProtectionFailed => TrackerError::Forbidden,
                SourceError::Limit => TrackerError::Limit,
            })?;
        let endpoint = selected.ok_or(TrackerError::Invalid)?;
        if !current() {
            return Err(TrackerError::Cancelled);
        }
        self.transport.announce(&endpoint, request, current)
    }
}
