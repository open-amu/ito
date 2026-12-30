//! A path audit can permit a handoff. It cannot show that a full
//! volume can accept data again or acknowledge a failed write.

use super::*;
use ito_ports::network::NetworkDriver;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Transfer {
    Idle,
    Active,
    WaitingForFiles,
    WaitingForSpace,
    Interrupted,
    Damaged,
}

impl Transfer {
    pub(super) fn observed(sample: &ito_libtorrent::Observation) -> Self {
        if sample.transferring || !sample.idle || !sample.checked {
            Self::Active
        } else {
            Self::Idle
        }
    }

    pub(super) fn after_output_full(
        self,
        interrupted: Result<bool, DriverError>,
    ) -> Result<Self, ProfileError> {
        match interrupted {
            // An issued pause or recheck still owns the same sync.
            Ok(false) => Ok(self),
            // Only a failed worker audits its original pins. A failed
            // audit cannot turn the worker back into a usable writer.
            Ok(true) | Err(DriverError::Storage(_)) => Ok(Self::WaitingForSpace),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn retire(self, desired: Desired, full: bool) -> bool {
        match self {
            Self::Idle | Self::Active | Self::WaitingForFiles => false,
            Self::Interrupted => true,
            Self::Damaged => desired != Desired::Removed,
            // Removal has a separate stop. A pause can have arrived
            // before we first saw the failure. Carry it to the successor.
            Self::WaitingForSpace => match desired {
                Desired::Paused => true,
                Desired::Run => !full,
                Desired::Removed => false,
            },
        }
    }
}

impl SessionWorker<'_> {
    pub(super) fn observe(&mut self, task: &Task, binding: Binding) -> Result<(), ProfileError> {
        if self.waiter.is_none() {
            self.waiter = Some(self.driver.transfer_waiter(binding)?);
        }
        let observed = self.driver.pump(binding)?;
        self.checked = observed.checked;
        self.received = observed.network_bytes;
        if observed.needs_recheck {
            self.damaged(task, binding);
        } else {
            self.transfer = Transfer::observed(&observed);
        }
        self.shared.playback.notify(self.task_id);
        Ok(())
    }

    // A failed read revokes possession, even if all disk requests settled.
    // Never reuse this picker or open another route while waiting to drain.
    pub(super) fn damaged(&mut self, task: &Task, binding: Binding) {
        self.transfer = Transfer::Damaged;
        self.driver.inhibit_network(binding);
        self.network.invalidate();
        self.sharing = None;
        self.flow = None;
        // Retirement can start before the next publication and then wait
        // on a reader. Withdraw the damaged sample before that drain.
        self.shared.parking.set(
            task,
            Report::Live(self.hold, RouteFact::Pending, self.observation(task, true)),
        );
    }
}
