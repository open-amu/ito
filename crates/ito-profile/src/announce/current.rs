//! Cancellation narrows each live grant between short transport waits.
//! Neither retirement nor shutdown rewrites the profile's network policy.

#[cfg(test)]
mod tests;

use ito_domain::SourcePrivacy;
use ito_ports::{
    network::{Announce, TrackerClient, TrackerError, TrackerKey, TrackerReply, TrackerSources},
    sources::TrackerBatch,
};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Current<'a> {
    pub(super) transport: &'a dyn TrackerClient,
    pub(super) closing: &'a AtomicBool,
    pub(super) cancelled: &'a AtomicBool,
    // Only an editable public batch uses an address instead of the
    // writer's fixed ordinal for scheduling.
    pub(super) selected: Option<(TrackerBatch, TrackerKey, NonZeroU16)>,
}

impl TrackerClient for Current<'_> {
    fn tracker_key(&self) -> Option<TrackerKey> {
        self.selected.map(|(_, key, _)| key)
    }

    fn is_cancelled(&self) -> bool {
        self.closing.load(Ordering::Acquire)
            || self.cancelled.load(Ordering::Acquire)
            || self.transport.is_cancelled()
    }

    fn announce(
        &self,
        sources: TrackerSources<'_>,
        ordinal: u16,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        if let Some((batch, _, position)) = self.selected
            && (request.privacy != SourcePrivacy::Public
                || ordinal != position.get()
                || !matches!(sources, TrackerSources::Initial(list) if TrackerBatch::of(Some(list)) == batch))
        {
            return Err(TrackerError::Cancelled);
        }
        let allowed = || !self.is_cancelled() && current() && !self.is_cancelled();
        if !allowed() {
            return Err(TrackerError::Cancelled);
        }
        let reply = self
            .transport
            .announce(sources, ordinal, request, &allowed)?;
        if self.is_cancelled() {
            return Err(TrackerError::Cancelled);
        }
        Ok(reply)
    }
}
