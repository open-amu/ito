//! Missing or changed names can only be acknowledged by explicit retirement.
//! Keep the completed result available without reopening any handles.

use super::{DriverError, Lifetime, Result, Stage};
use crate::backend::transfer::Sealed;
use ito_domain::Binding;
use ito_ports::{
    delivery::CreateEvidence,
    files::{ClosedGroup, ManagedWrite},
};

impl<W: ManagedWrite> Lifetime<W> {
    pub(in crate::backend) fn stop(&mut self, binding: Binding) -> Result<ClosedGroup> {
        let group = self.poll_retirement(binding)?.group();
        // Keep the completed retirement until the host explicitly gives
        // up the seal. Dropping the owner first still reports the loss.
        match group {
            Ok(
                ClosedGroup::MissingContainer
                | ClosedGroup::MissingMember
                | ClosedGroup::ChangedPaths,
            ) => {}
            Ok(ClosedGroup::Verified) | Err(_) => {
                self.0 = Stage::Retired(CreateEvidence::Bound(binding), group.map(|_| ()));
            }
        }
        group
    }

    pub(in crate::backend) fn stop_writes(&mut self, binding: Binding) -> Result<usize> {
        Ok(self.seal(binding)?.writers)
    }

    pub(in crate::backend) fn retire_unsealed(&mut self, binding: Binding) -> Result<()> {
        self.seal(binding)?.confirm_stop()
    }

    fn seal(&mut self, binding: Binding) -> Result<Sealed> {
        let sealed = self.poll_retirement(binding)?;
        self.0 = Stage::Retired(CreateEvidence::Bound(binding), sealed.confirm_stop());
        Ok(sealed)
    }

    fn poll_retirement(&mut self, binding: Binding) -> Result<Sealed> {
        let evidence = CreateEvidence::Bound(binding);
        if self.owns(binding) {
            let retired = Stage::Retired(evidence, Err(DriverError::Native));
            let Stage::Bound(_, live) = std::mem::replace(&mut self.0, retired) else {
                return Err(DriverError::Closed);
            };
            self.0 = Stage::Retiring(binding, Box::new(live.retire()));
        }
        let Stage::Retiring(current, retirement) = &mut self.0 else {
            return Err(DriverError::Unauthorized);
        };
        if *current != binding {
            return Err(DriverError::Unauthorized);
        }
        let result = retirement.poll().ok_or(DriverError::Pending)?;
        if let Err(error) = result {
            self.0 = Stage::Retired(evidence, Err(error));
        }
        result
    }

    pub(in crate::backend) fn close(self) -> Result<()> {
        match self.0 {
            Stage::Registered(registration) => registration.close(),
            Stage::Retired(_, result) => result,
            Stage::Bound(_, live) => live.retire().finish(),
            Stage::Retiring(_, retirement) => retirement.finish(),
        }
    }
}
