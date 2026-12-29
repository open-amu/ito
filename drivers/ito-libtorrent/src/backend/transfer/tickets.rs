//! Native disk tickets are serviced between owner jobs as well as within a
//! host pump or playback turn. A drain never observes the session, so its
//! first failure waits for the next observation or collection.

mod policy;
mod request;

use super::{DriverError, Live, ManagedWrite, Result};
use crate::backend::signal::DiskSignal;
use ito_ports::store::StoreFailure;
pub(super) use policy::TicketPolicy;
use std::{sync::Arc, time::Instant};

// Tickets per turn before queued controls get a chance to run.
const PAGE: usize = 64;

// Upload failures are delivered through the native recheck path. Ordinary
// writes can wait for verification before prompting another observation.
pub(super) enum Effect {
    Upload,
    Read,
    Write,
    Clear,
    Flush,
}

pub(super) enum Deferred {
    Once(DriverError),
    PayloadDenied(Effect),
    Unavailable,
    Unreadable,
    OutputFull,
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
                Ok(false) | Err(DriverError::Pending) => break,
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
        self.interrupted() || matches!(self.deferred, Some(Deferred::PayloadDenied(_)))
    }

    pub(in crate::backend) fn interrupted(&self) -> bool {
        matches!(
            self.deferred,
            Some(Deferred::Unavailable | Deferred::Unreadable | Deferred::OutputFull)
        )
    }

    pub(in crate::backend) fn unreadable(&self) -> bool {
        matches!(self.deferred, Some(Deferred::Unreadable))
    }

    // A checkpoint or file audit can discover a delayed write failure
    // outside a native request. Quiesce this writer just as for a failed
    // ticket. Only a fresh writer may reuse the bytes after verification.
    pub(super) fn flush_transfer(&mut self) -> std::result::Result<(), StoreFailure> {
        self.disk.flush().inspect_err(|cause| {
            if *cause == StoreFailure::OutputFull {
                self.deferred = Some(Deferred::OutputFull);
                self.progress.notify();
            }
        })
    }

    pub(super) fn interrupted_data_ticket(&self) -> bool {
        matches!(
            self.deferred,
            Some(Deferred::PayloadDenied(Effect::Read | Effect::Write) | Deferred::OutputFull)
        )
    }

    pub(super) fn report_deferred(&mut self) -> Result<()> {
        match self.deferred {
            Some(Deferred::Unavailable | Deferred::Unreadable) => {
                Err(DriverError::Storage(StoreFailure::Unavailable))
            }
            Some(Deferred::OutputFull) => Err(DriverError::Storage(StoreFailure::OutputFull)),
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
}
