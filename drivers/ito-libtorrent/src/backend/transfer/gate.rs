//! A matching native priority vector cannot substitute for a committed
//! selection. Both ingress paths require the latest host projection.

use super::{DriverError, Libtorrent, Live, Result};
use ito_domain::{Binding, CreateAttempt, Creation, Desired, SelectionStatus, Task};
use ito_ports::files::ManagedWrite;

impl<W: ManagedWrite> Libtorrent<W> {
    /// Allow the registered peer to send payloads for the current selection.
    /// Serialize the latest host snapshot with user intent changes. Repeating
    /// this call for an already open gate does not make a second connection.
    pub fn start_transfer(&self, task: &Task) -> Result<()> {
        self.admit(task, |live, transferring| {
            if !transferring {
                live.native.start_transfer()?;
            }
            Ok(())
        })
    }

    /// Submit one exact logical piece (up to 4 MiB) for offline verification.
    /// The trusted host supplies its latest projection, serialized with intent
    /// changes. Magnet sessions reject locally supplied pieces.
    pub fn submit_piece(&self, task: &Task, index: u32, data: Vec<u8>) -> Result<()> {
        if !(1..=4 << 20).contains(&data.len()) {
            return Err(DriverError::Invalid);
        }
        self.admit(task, move |live, _| {
            Ok(live.native.submit_piece(index, &data)?)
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
            || task.desired() != Desired::Run
            || task.writers().binding_paused(binding) != Some(false)
        {
            return Err(DriverError::Unauthorized);
        }
        self.call(move |owner| {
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
            grant(live, snapshot.transferring)
        })?
    }
}
