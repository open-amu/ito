//! Recheck through the installed group before replying to the worker.
//! Only a completed request may wake observers or record a disk failure.

use super::{
    Deferred, DriverError, Effect, Instant, Live, ManagedWrite, Result, StoreFailure, TicketPolicy,
};
use ito_lt_sys::DiskRequest;

enum Failure {
    Pending,
    Failed(Effect, StoreFailure),
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn service_ticket(&mut self) -> Result<bool> {
        if !self.tickets.ready(Instant::now()) {
            return Err(DriverError::Pending);
        }
        let width = self.layout.piece_length();
        let total = self.layout.total_bytes();
        let disk = &mut self.disk;
        let policy = &mut self.tickets;
        let mut notify = false;
        let operation = self
            .native
            .service_with_recheck_retry(
                |request| {
                    let (effect, result) = match request {
                        DiskRequest::UploadRead { offset, bytes } => {
                            (Effect::Upload, disk.read(offset, bytes))
                        }
                        DiskRequest::Read { offset, bytes } => {
                            (Effect::Read, disk.read(offset, bytes))
                        }
                        DiskRequest::Write { offset, bytes } => {
                            (Effect::Write, disk.write(offset, bytes))
                        }
                        DiskRequest::Clear { offset, length } => {
                            let valid = offset.is_multiple_of(width)
                                && total.checked_sub(offset).map(|n| n.min(width))
                                    == Some(length.into());
                            let result = if valid {
                                disk.clear(offset / width)
                            } else {
                                Err(StoreFailure::OutOfRange)
                            };
                            (Effect::Clear, result)
                        }
                        DiskRequest::Flush => (Effect::Flush, disk.sync_pins()),
                    };
                    notify = match effect {
                        Effect::Upload | Effect::Read | Effect::Clear | Effect::Flush => true,
                        Effect::Write => result.is_err(),
                    };
                    result.map_err(|cause| {
                        if policy.defer(
                            &effect,
                            cause,
                            || disk.check_pins(),
                            || disk.is_lease_pending(),
                        ) {
                            Failure::Pending
                        } else {
                            Failure::Failed(effect, cause)
                        }
                    })
                },
                |failure| matches!(failure, Failure::Pending),
            )
            .inspect_err(|_| self.progress.notify())?;
        let Some(result) = operation else {
            return Ok(false);
        };
        if matches!(result, Err(Failure::Pending)) {
            return Err(DriverError::Pending);
        }
        policy.completed();
        if notify {
            self.progress.notify();
        }
        if let Err(Failure::Failed(effect, cause)) = result {
            // The worker revokes the grant and flags a failed upload.
            // Do not turn a racing pause into an unknown outcome.
            if matches!(effect, Effect::Upload) {
                return Ok(true);
            }
            // Even the first flush can end the worker before any payload
            // is pinned. The observing turn and later polls must agree
            // that this writer needs retirement.
            let ordinary = matches!(self.tickets, TicketPolicy::Ordinary);
            self.deferred = Some(match cause {
                StoreFailure::Unavailable | StoreFailure::Busy => Deferred::Unavailable,
                StoreFailure::Unauthorized if ordinary && self.disk.is_lease_pending() => {
                    Deferred::Unavailable
                }
                StoreFailure::Unauthorized if self.disk.has_payloads() => {
                    match self.disk.sync_pins() {
                        Ok(()) => Deferred::PayloadDenied(effect),
                        // The lease can disappear between the two checks.
                        Err(StoreFailure::Unavailable | StoreFailure::Busy) if ordinary => {
                            Deferred::Unavailable
                        }
                        // Shutdown may be the first observer after a drain.
                        // A failed sync cannot count as a path denial.
                        Err(error @ StoreFailure::OutcomeUnknown) => {
                            return Err(DriverError::Storage(error));
                        }
                        Err(_) => return Err(DriverError::Storage(cause)),
                    }
                }
                _ => return Err(DriverError::Storage(cause)),
            });
            self.report_deferred()?;
        }
        Ok(true)
    }
}
