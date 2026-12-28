//! Recheck through the installed group before replying to the worker.
//! Only a completed request may wake observers or record a disk failure.

use super::{Deferred, DriverError, Effect, Instant, Live, ManagedWrite, Result, StoreFailure};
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
            // The first flush can fail before any payload is pinned.
            // Remember the failure, never infer that the lease is valid.
            if cause == StoreFailure::Unavailable {
                self.deferred = Some(Deferred::Unavailable);
            } else if cause == StoreFailure::Unauthorized
                && self.disk.has_payloads()
                && self.disk.sync_pins().is_ok()
            {
                self.deferred = Some(Deferred::PayloadDenied(effect));
            }
            return Err(DriverError::Storage(cause));
        }
        Ok(true)
    }
}
