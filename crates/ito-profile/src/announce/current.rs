//! Cancellation narrows each live grant between short transport waits.
//! Neither retirement nor shutdown rewrites the profile's network policy.

#[cfg(test)]
mod tests;

use ito_ports::network::{Announce, TrackerClient, TrackerError, TrackerReply, TrackerSources};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Current<'a> {
    pub(super) transport: &'a dyn TrackerClient,
    pub(super) closing: &'a AtomicBool,
    pub(super) cancelled: &'a AtomicBool,
}

impl TrackerClient for Current<'_> {
    fn announce(
        &self,
        sources: TrackerSources<'_>,
        ordinal: u16,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        let running =
            || !self.closing.load(Ordering::Acquire) && !self.cancelled.load(Ordering::Acquire);
        let allowed = || running() && current() && running();
        if !allowed() {
            return Err(TrackerError::Cancelled);
        }
        let reply = self
            .transport
            .announce(sources, ordinal, request, &allowed)?;
        if !running() {
            return Err(TrackerError::Cancelled);
        }
        Ok(reply)
    }
}
