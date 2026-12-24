//! A matching native priority vector cannot substitute for a committed
//! selection. Both ingress paths require the latest host projection.

use super::{DriverError, Libtorrent, Live, Result};
use ito_domain::{Binding, CreateAttempt, Creation, Desired, SelectionStatus, Task};
use ito_lt_sys::NativeError;
use ito_ports::{files::ManagedWrite, store::StoreFailure};

impl<W: ManagedWrite> Libtorrent<W> {
    /// Allow the registered peer to send payloads for the current selection.
    /// Serialize the latest host snapshot with user intent changes. Repeating
    /// this call for an already open gate does not make a second connection.
    pub fn start_transfer(&self, task: &Task) -> Result<()> {
        let tracked = self.mode.tracked();
        let version = task.control_version();
        self.admit(task, move |live, transferring| {
            if tracked && !live.route.may_start(version) {
                return Err(DriverError::Unauthorized);
            }
            if !transferring {
                live.native.start_transfer()?;
                live.progress.notify();
            }
            Ok(())
        })
    }

    /// Submit one exact logical piece (up to 4 MiB) for offline verification.
    /// The trusted host supplies its latest projection, serialized with intent
    /// changes. Magnet sessions reject locally supplied pieces. A suspect
    /// piece needs a paused selection recheck even if have returns false.
    pub fn submit_piece(&self, task: &Task, index: u32, data: Vec<u8>) -> Result<()> {
        if !(1..=4 << 20).contains(&data.len()) {
            return Err(DriverError::Invalid);
        }
        self.admit(task, move |live, _| {
            live.native.submit_piece(index, &data).map_err(|error| {
                if error == NativeError::PieceRecheckRequired {
                    DriverError::Storage(StoreFailure::PieceRecheckRequired { piece_index: index })
                } else {
                    DriverError::from(error)
                }
            })
        })
    }

    fn admit(
        &self,
        task: &Task,
        grant: impl FnOnce(&mut Live<W>, bool) -> Result<()> + Send + 'static,
    ) -> Result<()> {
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
            if owner.control.blocks_payload() {
                return Err(DriverError::Pending);
            }
            let live = owner.lifetime.access(binding)?;
            if live.installed.as_ref().map(|selection| selection.key()) != Some(key) {
                return Err(DriverError::Unauthorized);
            }
            let snapshot = live.pump()?;
            if !live.matches(&snapshot)
                || (!snapshot.idle && !snapshot.transferring)
                || snapshot.paused
            {
                return Err(DriverError::Pending);
            }
            grant(live, snapshot.transferring)?;
            live.restart.retire();
            Ok(())
        })?
    }
}
