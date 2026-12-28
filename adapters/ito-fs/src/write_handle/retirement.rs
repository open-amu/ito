//! Classify missing or changed members only after sync and writeback
//! shutdown. Every verdict still needs the original group lease.

use super::{PayloadHandle, Pin, Result, StoreFailure, WriteHandle};
use ito_ports::files::ClosedGroup;

impl WriteHandle {
    pub(super) fn audit_retirement(&self) -> Result<ClosedGroup> {
        match self.inspect_synced() {
            // A changed name can deny a seal. Only the original lease
            // can establish closure despite that change.
            Err(StoreFailure::Unauthorized) => self
                .container
                .check_lease()
                .map(|()| ClosedGroup::ChangedPaths),
            result => result,
        }
    }

    // Classify loss only after checking the other pins. One missing
    // name cannot conceal a replacement or alias elsewhere in the group.
    fn inspect_synced(&self) -> Result<ClosedGroup> {
        if self.container.is_missing()? {
            self.files.iter().try_for_each(Pin::verify_displaced)?;
            if let Some(selected) = &self.payloads {
                selected.verify_displaced()?;
            }
            return Ok(ClosedGroup::MissingContainer);
        }
        let base_missing = Pin::has_missing_members(&self.files, &self.container)?;
        let payload_missing = self
            .payloads
            .as_ref()
            .map_or(Ok(false), PayloadHandle::has_missing_members)?;
        if base_missing || payload_missing {
            return Ok(ClosedGroup::MissingMember);
        }
        Ok(ClosedGroup::Verified)
    }
}
