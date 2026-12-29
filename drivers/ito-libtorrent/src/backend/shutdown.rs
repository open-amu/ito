//! Temporary host shutdown never synthesizes a pause or removal command.
//! Each poll offers the owner one bounded turn. Only retirement of the
//! original native session and every pinned handle can yield evidence.

mod fence;

use super::{DriverError, Libtorrent, Owner, Result, failure};
pub(super) use fence::Fence;
use fence::Phase;
use ito_domain::{Binding, Execution};
use ito_ports::{
    files::{ClosedGroup, ManagedWrite},
    shutdown::{ShutdownDriver, StoppedWriter},
    store::{History, StoreFailure},
};
use std::sync::mpsc::TrySendError;

impl<W: ManagedWrite> ShutdownDriver for Libtorrent<W> {
    fn pause_for_shutdown(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<bool, StoreFailure> {
        self.shutdown.authorize(history, binding)?;
        if self.shutdown.signal()? {
            return Ok(true);
        }
        self.offer_shutdown(binding)?;
        Ok(false)
    }

    fn retire_unsealed(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<Binding, StoreFailure> {
        self.shutdown.authorize(history, binding)?;
        if self.shutdown.retire_unsealed()? {
            return Ok(binding);
        }
        self.offer_shutdown(binding)?;
        Err(StoreFailure::Busy)
    }

    fn close_writer(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<StoppedWriter, StoreFailure> {
        self.shutdown.authorize(history, binding)?;
        if self.shutdown.close()? {
            return Ok(StoppedWriter { history, binding });
        }
        self.offer_shutdown(binding)?;
        Err(StoreFailure::Busy)
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// True once shutdown observed an ordinary piece read failure with
    /// verified paths on this execution. Count it only after a durable
    /// handoff. This observation neither proves closure nor permits I/O.
    pub fn unreadable_at_close(&self, execution: Execution) -> bool {
        self.shutdown.unreadable(execution)
    }

    fn offer_shutdown(&self, binding: Binding) -> std::result::Result<(), StoreFailure> {
        let sender = self.sender.as_ref().ok_or(StoreFailure::Closed)?;
        match sender.try_send(Box::new(move |owner| owner.advance_shutdown(binding))) {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(StoreFailure::Closed),
        }
    }
}

impl<W: ManagedWrite> Owner<W> {
    fn advance_shutdown(&mut self, binding: Binding) {
        match self.shutdown_step(binding) {
            Ok(()) | Err(DriverError::Pending) => {}
            // A pause itself can submit a flush ticket. A failed audit
            // cannot attest a pause. Only joining the owner can now prove
            // closure, with no sample and no ordinary shutdown receipt.
            Err(DriverError::Storage(StoreFailure::Unavailable | StoreFailure::OutputFull))
                if matches!(self.shutdown.phase(), Phase::Requested | Phase::Pausing)
                    && self.lifetime.ready().is_some_and(|live| live.interrupted()) =>
            {
                if self.lifetime.ready().is_some_and(|live| live.unreadable()) {
                    self.shutdown.record_unreadable();
                }
                self.shutdown.publish(Phase::PauseAuditFailed);
            }
            Err(DriverError::Storage(StoreFailure::OutputFull))
                if matches!(self.shutdown.phase(), Phase::Pausing) => {}
            Err(DriverError::Storage(StoreFailure::Unauthorized))
                if matches!(self.shutdown.phase(), Phase::Requested | Phase::Pausing) =>
            {
                self.shutdown.publish(Phase::PauseAuditFailed);
            }
            Err(error) => self.shutdown.publish(Phase::Failed(failure(error))),
        }
    }

    fn shutdown_step(&mut self, binding: Binding) -> Result<()> {
        match self.shutdown.phase() {
            Phase::Requested => {
                // Already sent commands keep their original inspection path.
                // Never turn an unresolved user action into a host pause.
                if !self.lifetime.owns(binding) {
                    return Err(DriverError::Closed);
                }
                if !self.control.settled()? || self.control.blocks_payload() {
                    return Err(DriverError::Pending);
                }
                self.lifetime.attachment(binding)?.motion(true)?;
                self.shutdown.publish(Phase::Pausing);
            }
            Phase::Pausing => {
                let group = self.lifetime.attachment(binding)?;
                if group.observed_pause()? {
                    self.shutdown.publish(if group.selected() {
                        Phase::Paused
                    } else {
                        // No payload mapping exists. Closing the pinned base
                        // group itself still has to flush all base files.
                        Phase::Flushed
                    });
                }
            }
            Phase::Retiring => {
                self.lifetime.retire_unsealed(binding)?;
                self.shutdown.publish(Phase::Retired);
            }
            Phase::Closing => self.shutdown.publish(match self.lifetime.stop(binding)? {
                ClosedGroup::Verified => Phase::Closed,
                ClosedGroup::MissingContainer
                | ClosedGroup::MissingMember
                | ClosedGroup::ChangedPaths => Phase::CloseAuditFailed,
            }),
            Phase::Open
            | Phase::Paused
            | Phase::PauseAuditFailed
            | Phase::CloseAuditFailed
            | Phase::AuditFailed
            | Phase::Retired
            | Phase::Flushed
            | Phase::Closed
            | Phase::Failed(_) => {}
        }
        Ok(())
    }
}
