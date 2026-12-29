//! Recheck through the installed group before replying to the worker.
//! Only a completed request may wake observers or record a disk failure.

use super::{
    Deferred, DriverError, Effect, Instant, Live, ManagedWrite, Result, StoreFailure, TicketPolicy,
};
use ito_lt_sys::DiskRequest;

enum Failure {
    Pending(StoreFailure),
    Unreadable,
    Refused,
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
        let restart = &mut self.restart;
        let policy = &mut self.tickets;
        let mut notify = false;
        let operation = self
            .native
            .service_with_upload_refusal(
                |request| {
                    let (effect, result) = match request {
                        DiskRequest::UploadRead { offset, bytes } => {
                            let read = disk.read(offset, bytes);
                            if let Err(cause) = read
                                && super::policy::refuse_upload(cause, || {
                                    disk.read_failure_persists(offset, bytes)
                                })
                            {
                                notify = true;
                                return Err(Failure::Refused);
                            }
                            (Effect::Upload, read)
                        }
                        DiskRequest::Read { offset, bytes } => {
                            let read = disk.read(offset, bytes);
                            if read == Err(StoreFailure::Unavailable)
                                && matches!(policy, TicketPolicy::Ordinary)
                                && disk.read_failure_persists(offset, bytes)
                            {
                                notify = true;
                                return Err(Failure::Unreadable);
                            }
                            (Effect::Read, read)
                        }
                        DiskRequest::Write { offset, bytes } => {
                            (Effect::Write, restart.write(disk, offset, bytes))
                        }
                        DiskRequest::Clear { offset, length } => {
                            let valid = offset.is_multiple_of(width)
                                && total.checked_sub(offset).map(|n| n.min(width))
                                    == Some(length.into());
                            let result = if valid {
                                disk.clear(offset / width)
                                    .map(|()| restart.clear(offset / width))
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
                            Failure::Pending(cause)
                        } else {
                            Failure::Failed(effect, cause)
                        }
                    })
                },
                |failure| matches!(failure, Failure::Pending(_)),
                |failure| matches!(failure, Failure::Refused),
            )
            .inspect_err(|_| self.progress.notify())?;
        let Some(result) = operation else {
            return Ok(false);
        };
        if !matches!(result, Err(Failure::Pending(_))) {
            policy.completed();
            if notify {
                self.progress.notify();
            }
        }
        self.deferred = Some(match result {
            Err(Failure::Pending(cause)) => {
                // An issued pause can wait on its original sync. Tell the
                // host why, without failing the worker or resending bytes.
                return Err(match cause {
                    StoreFailure::OutputFull => DriverError::Storage(cause),
                    _ => DriverError::Pending,
                });
            }
            // Both upload failures close the grant. Only a failed read under
            // a live grant implicates data. Neither interrupts a racing pause.
            Ok(()) | Err(Failure::Refused | Failure::Failed(Effect::Upload, _)) => return Ok(true),
            Err(Failure::Unreadable) => Deferred::Unreadable,
            Err(Failure::Failed(effect, cause)) => match cause {
                StoreFailure::Unavailable | StoreFailure::Busy => Deferred::Unavailable,
                StoreFailure::OutputFull => Deferred::OutputFull,
                StoreFailure::Unauthorized => self.denied_ticket(effect)?,
                _ => return Err(DriverError::Storage(cause)),
            },
        });
        self.report_deferred()?;
        Ok(true)
    }

    fn denied_ticket(&mut self, effect: Effect) -> Result<Deferred> {
        if matches!(self.tickets, TicketPolicy::Ordinary) && self.disk.is_lease_pending() {
            return Ok(Deferred::Unavailable);
        }
        let denied = DriverError::Storage(StoreFailure::Unauthorized);
        if !self.disk.has_payloads() {
            return Err(denied);
        }
        match self.disk.sync_pins() {
            Ok(()) => Ok(Deferred::PayloadDenied(effect)),
            Err(StoreFailure::OutputFull) => Ok(Deferred::OutputFull),
            // The lease can disappear between the two checks. After the
            // last denied recheck, keep the member failure for a separate
            // stop. That stop must sync and close the entire group itself.
            Err(StoreFailure::Unavailable | StoreFailure::Busy) => match self.tickets {
                TicketPolicy::Ordinary => Ok(Deferred::Unavailable),
                TicketPolicy::Recheck(_) if matches!(effect, Effect::Read | Effect::Write) => {
                    Ok(Deferred::PayloadDenied(effect))
                }
                TicketPolicy::Recheck(_) | TicketPolicy::Pause => Err(denied),
            },
            // Shutdown may be the first observer after a drain.
            // A failed sync cannot count as a path denial.
            Err(error @ StoreFailure::OutcomeUnknown) => Err(DriverError::Storage(error)),
            Err(_) => Err(denied),
        }
    }
}
