//! A matching native priority vector cannot substitute for a committed
//! selection. Both ingress and file recovery need the latest host projection.

use super::{DriverError, Libtorrent, Live, Result};
use crate::backend::{attachment::Attachment, delivery::Mode};
use ito_domain::{Binding, CreateAttempt, Creation, Desired, SelectionStatus, Task};
use ito_lt_sys::{ConnectedPeer, NativeError};
use ito_ports::{
    checkpoint::MAX_PIECE_BYTES, files::ManagedWrite, network::NetworkAction, store::StoreFailure,
};

impl<W: ManagedWrite> Libtorrent<W> {
    /// Sample completed handshakes on this exact transfer without driving
    /// the disk or granting network access. Supply the current verified
    /// action for a tracked session. Only a loopback session accepts None.
    /// Recheck caller and route authority before delivering the result.
    pub fn connected_peers(
        &self,
        task: &Task,
        route: Option<&NetworkAction>,
    ) -> Result<Vec<ConnectedPeer>> {
        let expected = match (self.mode, route) {
            (Mode::Loopback, None) => None,
            (Mode::Trackers(_), Some(action))
                if action.control_version == task.control_version()
                    && action.binding.attempt.execution == task.execution()
                    && action.revision.get() <= task.revision().get() =>
            {
                Some(action.clone())
            }
            _ => return Err(DriverError::Unauthorized),
        };
        let rows = self.with_bound_transfer(task, move |live| {
            if let Some(action) = expected
                && (!live.route.authorizes(&action)
                    || !live.route.may_start(action.control_version))
            {
                return Err(DriverError::Unauthorized);
            }
            Ok(live.native.connected_peers()?)
        })?;
        if self.shutdown.fenced() {
            return Err(DriverError::Closed);
        }
        Ok(rows)
    }

    /// Allow the registered peer to send payloads for the current selection.
    /// Serialize the latest host snapshot with user intent changes. Repeating
    /// this call for an already open gate does not make a second connection.
    pub fn start_transfer(&self, task: &Task) -> Result<()> {
        let mode = self.mode;
        let version = task.control_version();
        self.with_transfer(task, move |live, snapshot| {
            if mode.tracked() && !live.route.may_start(version) {
                return Err(DriverError::Unauthorized);
            }
            live.begin_transfer(|native| {
                if !snapshot.transferring {
                    native.start_transfer()?;
                }
                Ok(())
            })?;
            if !snapshot.transferring {
                live.progress.notify();
            }
            if !snapshot.needs_recheck {
                live.reoffer(mode)?;
            }
            Ok(())
        })
    }

    /// Submit one exact logical piece (up to [MAX_PIECE_BYTES]) for offline verification.
    /// The trusted host supplies its latest projection, serialized with intent
    /// changes. Magnet sessions reject locally supplied pieces. A suspect
    /// piece needs a paused selection recheck even if have returns false.
    pub fn submit_piece(&self, task: &Task, index: u32, data: Vec<u8>) -> Result<()> {
        if !(1..=MAX_PIECE_BYTES).contains(&data.len()) {
            return Err(DriverError::Invalid);
        }
        self.with_transfer(task, move |live, _| {
            live.begin_transfer(|native| {
                native.submit_piece(index, &data).map_err(|error| {
                    if error == NativeError::PieceRecheckRequired {
                        DriverError::Storage(StoreFailure::PieceRecheckRequired {
                            piece_index: index,
                        })
                    } else {
                        DriverError::from(error)
                    }
                })
            })
        })
    }

    /// Check the original files after a path failure on a running task.
    /// Match the observed binding and choice against the installed group.
    /// Once the paths match, flush and audit them again on the owner.
    /// Retry transient failures on this writer. This issues no transfer
    /// or checkpoint. Intent can change during the check. Read it again
    /// before [Self::start_transfer].
    pub fn check_transfer_files(&self, task: &Task) -> Result<()> {
        self.with_transfer(task, |live, _| {
            live.disk.check_pins().map_err(DriverError::Storage)?;
            live.flush_transfer().map_err(DriverError::Storage)
        })
    }

    fn with_transfer(
        &self,
        task: &Task,
        operation: impl FnOnce(&mut Live<W>, &ito_lt_sys::TorrentLayout) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.with_bound_transfer(task, move |live| {
            let snapshot = live.pump()?;
            if !live.matches(&snapshot)
                || (!snapshot.idle && !snapshot.transferring)
                || snapshot.paused
            {
                return Err(DriverError::Pending);
            }
            operation(live, &snapshot)
        })
    }

    fn with_bound_transfer<T: Send + 'static>(
        &self,
        task: &Task,
        operation: impl FnOnce(&mut Live<W>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (Creation::Bound(number, id), Some(SelectionStatus::Confirmed(key))) =
            (task.creation(), task.selection())
        else {
            return Err(DriverError::Unauthorized);
        };
        let binding = Binding {
            attempt: CreateAttempt {
                execution: task.execution(),
                number,
            },
            id,
        };
        if task.is_frozen()
            || task.rechecking()
            || task.desired() != Desired::Run
            || task.writers().binding_paused(binding) != Some(false)
        {
            return Err(DriverError::Unauthorized);
        }
        self.call(move |owner| {
            if owner.shutdown.fenced() {
                return Err(DriverError::Closed);
            }
            // A sealed stop can still own its control receipt after
            // retirement. Check the binding before reporting congestion.
            let attachment = owner.lifetime.attachment(binding)?;
            if owner.control.blocks_payload() {
                return Err(DriverError::Pending);
            }
            let live = match attachment {
                Attachment::Ready(live) => live,
                Attachment::Failed(error) => return Err(*error),
                Attachment::Discovery { .. } => return Err(DriverError::Pending),
            };
            if live.installed.as_ref().map(|selection| selection.key()) != Some(key) {
                return Err(DriverError::Unauthorized);
            }
            operation(live)
        })?
    }
}

impl<W: ManagedWrite> Live<W> {
    // Neither ingress can service a single ticket until this owner turn
    // returns. Retire even an unpolled receipt before that first write.
    fn begin_transfer(
        &mut self,
        send: impl FnOnce(&mut ito_lt_sys::TorrentSession) -> Result<()>,
    ) -> Result<()> {
        send(&mut self.native)?;
        self.restart.retire();
        Ok(())
    }
}
