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
