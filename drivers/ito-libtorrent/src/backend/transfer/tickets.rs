//! Native disk tickets are serviced between owner jobs as well as within a
//! host pump or playback turn. A drain never observes the session, so its
//! first failure waits for the next observation or collection.

use super::{DriverError, Live, ManagedWrite, Result};
use crate::backend::signal::DiskSignal;
use ito_lt_sys::DiskRequest;
use ito_ports::store::StoreFailure;
use std::{sync::Arc, time::Instant};

// Tickets per turn before queued controls get a chance to run.
const PAGE: usize = 64;

// Upload failures are delivered through the native recheck path. Ordinary
// writes can wait for verification before prompting another observation.
pub(super) enum Effect {
    Upload,
    Read,
    Write,
    Observe,
}

pub(super) enum Deferred {
    Once(DriverError),
    PayloadDenied(Effect),
    Unavailable,
}

impl<W: ManagedWrite> Live<W> {
    /// Start offering this transfer's disk requests to the owner, once.
    /// True on the call that started it, so the owner drains at once. The
    /// next host turn reports a failed start and services later requests.
    pub(in crate::backend) fn watch(&mut self, signal: &Arc<DiskSignal>) -> bool {
        match self.watch.start(&self.native, signal) {
            Ok(started) => started,
            Err(error) => {
                // Keep the first failure. A later turn reports it once.
                if self.deferred.is_none() {
                    self.deferred = Some(Deferred::Once(error));
                    self.progress.notify();
                }
                false
            }
        }
    }

    /// Drain one page without observing the session. Preserve the first
    /// failure for the host. A full page can leave more tickets waiting.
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
                    self.deferred.get_or_insert(Deferred::Once(error));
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

    // A refused non-upload ticket fails the native disk worker. Preserve
    // the cause across observations, including playback and pause turns.
    // A later generic native error gives no evidence about the old pins.
    pub(in crate::backend) fn lost_access(&self) -> bool {
        matches!(
            self.deferred,
            Some(Deferred::PayloadDenied(_) | Deferred::Unavailable)
        )
    }

    pub(in crate::backend) fn interrupted(&self) -> bool {
        matches!(self.deferred, Some(Deferred::Unavailable))
    }

    pub(super) fn denied_data_ticket(&self) -> bool {
        matches!(
            self.deferred,
            Some(Deferred::PayloadDenied(Effect::Read | Effect::Write))
        )
    }

    pub(super) fn report_deferred(&mut self) -> Result<()> {
        match self.deferred {
            Some(Deferred::Unavailable) => Err(DriverError::Storage(StoreFailure::Unavailable)),
            Some(Deferred::PayloadDenied(_)) => {
                Err(DriverError::Storage(StoreFailure::Unauthorized))
            }
            Some(Deferred::Once(error)) => {
                self.deferred = None;
                Err(error)
            }
            None => Ok(()),
        }
    }

    // Charge both kinds of host turn for the tickets and the observation
    // that follows. A fallback starts another bounded page.
    pub(super) fn service_tickets<T>(
        &mut self,
        finish: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(T, bool)> {
        let started = self.turns.as_ref().map(|_| Instant::now());
        let mut batch = 0;
        while batch < PAGE && self.service_ticket()? {
            batch += 1;
        }
        let result = finish(self)?;
        if let (Some(turns), Some(started)) = (&mut self.turns, started) {
            turns.observe(started, Instant::now(), batch);
        }
        Ok((result, batch > 0))
    }

    // Service one ticket. False means none was waiting.
    fn service_ticket(&mut self) -> Result<bool> {
        let width = self.layout.piece_length();
        let total = self.layout.total_bytes();
        let disk = &mut self.disk;
        let mut effect = Effect::Observe;
        let mut waiting = false;
        let operation = self
            .native
            .service_with_flush_retry(
                |request| match request {
                    DiskRequest::UploadRead { offset, bytes } => {
                        effect = Effect::Upload;
                        disk.read(offset, bytes)
                    }
                    DiskRequest::Read { offset, bytes } => {
                        effect = Effect::Read;
                        disk.read(offset, bytes)
                    }
                    DiskRequest::Write { offset, bytes } => {
                        effect = Effect::Write;
                        disk.write(offset, bytes)
                    }
                    DiskRequest::Clear { offset, length } => {
                        if !offset.is_multiple_of(width)
                            || total.checked_sub(offset).map(|n| n.min(width))
                                != Some(length.into())
                        {
                            return Err(ito_ports::store::StoreFailure::OutOfRange);
                        }
                        disk.clear(offset / width)
                    }
                    // A pause ticket waits for durable writes on the original
                    // descriptors. A lost path must not disable the native
                    // session before it can acknowledge that pause. Checkpoints
                    // and final closure separately require the group audit.
                    DiskRequest::Flush => disk.sync_pins(),
                },
                |cause| {
                    waiting = self.awaiting_pause && *cause == StoreFailure::Unavailable;
                    waiting
                },
            )
            .inspect_err(|_| self.progress.notify())?;
        if waiting {
            return Err(DriverError::Pending);
        }
        let Some(result) = operation else {
            return Ok(false);
        };
        match effect {
            // The worker revokes the grant and flags a failed upload.
            // Do not turn a racing pause into an unknown outcome.
            Effect::Upload => self.progress.notify(),
            Effect::Read | Effect::Write | Effect::Observe => {
                if !matches!(effect, Effect::Write) || result.is_err() {
                    self.progress.notify();
                }
                // The first flush can fail before any payload is pinned.
                // Remember the failure, never infer that the lease is valid.
                if result == Err(StoreFailure::Unavailable) {
                    self.deferred = Some(Deferred::Unavailable);
                } else if result == Err(StoreFailure::Unauthorized)
                    && self.disk.has_payloads()
                    && self.disk.sync_pins().is_ok()
                {
                    self.deferred = Some(Deferred::PayloadDenied(effect));
                }
                result.map_err(DriverError::Storage)?;
            }
        }
        Ok(true)
    }
}
