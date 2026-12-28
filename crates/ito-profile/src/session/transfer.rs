//! A path audit can permit a handoff. It cannot show that a full
//! volume can accept data again or acknowledge a failed write.

use super::*;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Transfer {
    Idle,
    Active,
    WaitingForFiles,
    WaitingForSpace,
    Interrupted,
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
