//! A disk driver receives only positional transfers on the original pins.
//! Keep legacy appends and root attachment outside its capability.

use ito_ports::{
    files::{
        ClosedGroup, FileId, GroupClosure, ManagedPayload, ManagedWrite, PayloadExchange,
        PayloadInstallation,
    },
    store::StoreFailure,
};

use super::{PayloadHandle, Pin, Result, WriteHandle};

impl WriteHandle {
    fn pending_exchange(&self, cause: StoreFailure) -> bool {
        matches!(cause, StoreFailure::Unavailable | StoreFailure::Busy)
            || cause == StoreFailure::Unauthorized && self.is_lease_pending()
    }

    fn audit_retirement(&self) -> Result<ClosedGroup> {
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

impl ManagedWrite for WriteHandle {
    type Payload = PayloadHandle;

    fn base_count(&self) -> usize {
        self.files.len()
    }

    fn has_boundary(&self, index: usize) -> bool {
        self.files.get(index).is_some_and(Pin::supports_offsets)
    }

    fn has_payloads(&self) -> bool {
        self.has_payloads()
    }

    fn check_pins(&self) -> Result<()> {
        self.audit()
    }

    fn is_lease_pending(&self) -> bool {
        matches!(
            self.container.check_lease(),
            Err(StoreFailure::Unauthorized | StoreFailure::Unavailable | StoreFailure::Busy)
        )
    }

    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<()> {
        self.install_payloads(payloads)
    }

    fn prepare_exchange(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadExchange<'_, Self::Payload>> {
        self.stop_writeback()?;
        if let Some(previous) = &mut self.payloads {
            previous.sync_pins()?;
        }
        // Keep both groups through the last fallible operation. Only a
        // path refusal with verified candidate closure proves no exchange.
        match self.audit().and_then(|()| payloads.check(&self.container)) {
            Err(cause) if self.pending_exchange(cause) => Ok(PayloadExchange::Pending(payloads)),
            Err(StoreFailure::Unauthorized) => match payloads.try_close_uninstalled()? {
                Some(pins) => Ok(PayloadExchange::Pending(pins)),
                None => Ok(PayloadExchange::Refused),
            },
            Err(error) => Err(error),
            Ok(()) => Ok(PayloadExchange::Ready(Box::new(move || {
                self.payloads = Some(payloads);
            }))),
        }
    }

    fn try_install_payloads(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadInstallation<Self::Payload>> {
        // Recheck both groups before relinquishing the previous pins.
        // Neither a failed sync nor a failed join is a retryable audit.
        let stopped = self.stop_writeback();
        let mut previous = self.payloads.take();
        stopped.and(previous.as_mut().map_or(Ok(()), PayloadHandle::sync_pins))?;
        let audit = previous
            .as_ref()
            .map_or(Ok(()), PayloadHandle::audit)
            .and_then(|()| payloads.check(&self.container))
            .and_then(|()| self.audit_base());
        match audit {
            Err(cause) if self.pending_exchange(cause) => {
                self.payloads = previous;
                Ok(PayloadInstallation::Pending(payloads))
            }
            Err(error) => Err(error),
            Ok(()) => {
                self.payloads = Some(payloads);
                Ok(PayloadInstallation::Installed)
            }
        }
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.detach_payloads()
    }

    fn invalidate_payload_audit(&mut self, file_id: FileId) {
        if let Ok((pin, _)) = Self::selected(&mut self.payloads, file_id) {
            pin.invalidate_audit();
        }
    }

    fn invalidate_boundary_audit(&mut self, index: usize) {
        if let Some(pin) = self.files.get_mut(index) {
            pin.invalidate_audit();
        }
    }

    fn read_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_payload_at(file_id, offset, bytes)
    }

    fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.write_payload_at(file_id, offset, bytes)
    }

    fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_boundary_at(index, offset, bytes)
    }

    fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.write_boundary_at(index, offset, bytes)
    }

    fn sync_pins(&mut self) -> Result<()> {
        self.sync_all()?;
        // Only the lease remains to be checked. A different root or
        // lock cannot acknowledge the flush on the original pins.
        match self.container.check_lease() {
            Err(StoreFailure::Unauthorized) => Err(StoreFailure::Unavailable),
            result => result,
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.flush()
    }

    fn try_close_for_retirement(mut self) -> Result<GroupClosure<Self>> {
        self.sync_all().and(self.stop_writeback())?;
        // After audit_retirement a denial can only concern the lease.
        match self.audit_retirement() {
            Err(StoreFailure::Unauthorized | StoreFailure::Unavailable | StoreFailure::Busy) => {
                Ok(GroupClosure::Pending(self))
            }
            result => result.map(GroupClosure::Closed),
        }
    }

    fn close_for_retirement(mut self) -> Result<ClosedGroup> {
        self.sync_all().and(self.stop_writeback())?;
        self.audit_retirement()
    }

    fn close(self) -> Result<()> {
        self.close()
    }
}
