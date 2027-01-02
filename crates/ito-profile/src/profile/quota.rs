//! Quota changes must precede admission or wait until allocation has finished.

use super::{ManagedProfile, PrincipalId, ProfileError};

#[cfg(test)]
mod tests;

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ManagedProfile {
    /// Limit a principal's tasks until their output claims are released,
    /// including paused and removed tasks still holding files. This does not
    /// grant access. Lowering the limit never evicts an existing task.
    /// Zero blocks new additions. `None` removes the limit. A retry with
    /// the original application key and inputs still returns its receipt.
    /// After an unknown result, reapply the setting only if it is still desired.
    pub fn set_task_limit(
        &self,
        principal: PrincipalId,
        maximum: Option<u32>,
    ) -> Result<(), ProfileError> {
        self.shared.call(|| {
            // Do not lower the ceiling between the last admission check
            // and allocation of a visible file for a new task.
            let _admission = self.shared.scheduler.admit_metainfo()?;
            Ok(self.shared.store.set_claim_limit(principal, maximum)?)
        })
    }
}
