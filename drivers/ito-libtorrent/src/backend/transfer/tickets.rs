//! Native disk tickets are serviced between owner jobs as well as within a
//! host pump. A drain never observes the session, so its first failure
//! waits for the next pump to report it.

use super::{DriverError, Live, ManagedWrite, Result};
use crate::backend::signal::DiskSignal;
use ito_lt_sys::DiskRequest;
use std::{sync::Arc, time::Instant};

// Tickets per turn before queued controls get a chance to run.
pub(super) const PAGE: usize = 64;

impl<W: ManagedWrite> Live<W> {
    /// Start offering this transfer's disk requests to the owner, once.
    /// True on the call that started it, so the owner drains at once. The
    /// next pump reports a failed start, and pumps alone then advance it.
    pub(in crate::backend) fn watch(&mut self, signal: &Arc<DiskSignal>) -> bool {
        match self.watch.start(&self.native, signal) {
            Ok(started) => started,
            Err(error) => {
                // Keep the first failure. A later pump reports it once.
                if self.deferred.is_none() {
                    self.deferred = Some(error);
                }
                false
            }
        }
    }

    /// Service published disk tickets between owner jobs without observing
    /// the session, exactly as the ticket loop of a host pump would. The
    /// first failure stops draining until the next pump returns it. True if
    /// the page filled, so more tickets may be waiting.
    pub(in crate::backend) fn drain(&mut self) -> bool {
        if self.deferred.is_some() {
            return false;
        }
        let started = self.turns.as_ref().map(|_| Instant::now());
        let mut batch = 0;
        while batch < PAGE {
            match self.service_ticket() {
                Ok(true) => batch += 1,
                Ok(false) => break,
                Err(error) => {
                    self.deferred = Some(error);
                    break;
                }
            }
        }
        // A drain that found nothing is not a turn.
        if let (Some(turns), Some(started)) = (&mut self.turns, started)
            && batch > 0
        {
            turns.observe(started, Instant::now(), batch);
        }
        batch == PAGE
    }

    // Service one ticket. False means none was waiting.
    pub(super) fn service_ticket(&mut self) -> Result<bool> {
        let width = self.layout.piece_length();
        let total = self.layout.total_bytes();
        let disk = &mut self.disk;
        let mut peer_read = false;
        let operation = self.native.service(|request| match request {
            DiskRequest::UploadRead { offset, bytes } => {
                peer_read = true;
                disk.read(offset, bytes)
            }
            DiskRequest::Read { offset, bytes } => disk.read(offset, bytes),
            DiskRequest::Write { offset, bytes } => disk.write(offset, bytes),
            DiskRequest::Clear { offset, length } => {
                if !offset.is_multiple_of(width)
                    || total.checked_sub(offset).map(|n| n.min(width)) != Some(length.into())
                {
                    return Err(ito_ports::store::StoreFailure::OutOfRange);
                }
                disk.clear(offset / width)
            }
            DiskRequest::Flush => disk.flush(),
        })?;
        let Some(result) = operation else {
            return Ok(false);
        };
        // Native completion has already rejected this block. Its own
        // worker revokes the grant and flags the piece for recheck.
        // A failed upload cannot turn a racing pause into an unknown.
        if !peer_read {
            result.map_err(DriverError::Storage)?;
        }
        Ok(true)
    }
}
