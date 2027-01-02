//! A disk driver receives only positional transfers on the original pins.
//! Keep legacy appends and root attachment outside its capability.

use ito_ports::{
    files::{
        ClosedGroup, FileId, GroupClosure, ManagedPayload, ManagedWrite, PayloadExchange,
        PayloadInstallation,
    },
    store::StoreFailure,
};

use super::{PayloadHandle, Pin, Place, Result, WriteHandle};

impl WriteHandle {
    fn pending_exchange(&self, cause: StoreFailure) -> bool {
        matches!(cause, StoreFailure::Unavailable | StoreFailure::Busy)
            || cause == StoreFailure::Unauthorized && self.is_lease_pending()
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
        self.container.is_lease_pending()
    }

    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<()> {
        self.install_payloads(payloads)
    }

    fn prepare_exchange(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadExchange<'_, Self::Payload>> {
        // No picker mutation yet. Preserve both groups on a full sync.
        // A lost worker reply or another sync failure still takes priority.
        match self.finish_payload_writes(false) {
            Err(StoreFailure::OutputFull) => return Ok(PayloadExchange::WaitingForSpace(payloads)),
            other => other?,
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
                self.install(payloads);
            }))),
        }
    }

    fn try_install_payloads(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadInstallation<Self::Payload>> {
        self.finish_payload_writes(true)?;
        let audit = self
            .payloads
            .as_ref()
            .map_or(Ok(()), PayloadHandle::audit)
            .and_then(|()| payloads.check(&self.container))
            .and_then(|()| self.audit_base());
        match audit {
            Err(cause) if self.pending_exchange(cause) => {
                Ok(PayloadInstallation::Pending(payloads))
            }
            Err(error) => {
                self.forget_payloads();
                Err(error)
            }
            Ok(()) => {
                self.install(payloads);
                Ok(PayloadInstallation::Installed)
            }
        }
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.detach_payloads()
    }

    fn invalidate_payload_audit(&mut self, file_id: FileId) {
        if let Some(group) = self.payloads.as_mut()
            && let Ok(slot) = group.slot(file_id)
        {
            group.files[slot].invalidate_audit();
        }
    }

    fn invalidate_boundary_audit(&mut self, index: usize) {
        if let Some(pin) = self.files.get_mut(index) {
            pin.invalidate_audit();
        }
    }

    fn payload_length(&self, file_id: FileId) -> Result<Option<u64>> {
        self.transfers()?;
        let group = self.payloads.as_ref().ok_or(StoreFailure::Unauthorized)?;
        group.length(file_id).map(Some)
    }

    fn boundary_length(&self, index: usize) -> Result<Option<u64>> {
        self.transfers()?;
        let pin = self.files.get(index).ok_or(StoreFailure::OutOfRange)?;
        if !pin.supports_offsets() {
            return Err(StoreFailure::Unauthorized);
        }
        pin.current_length(&self.container).map(Some)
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
        self.sync_all()?;
        self.transfers()?;
        self.container.check()?;
        // A new hard link breaks exclusive custody even on an idle open
        // handle. Check its metadata in place. Only changed files require
        // a path audit or a reopen, including changes evicted before seal.
        for item in self.window.resident() {
            if !self.changed.contains(&item) {
                match item {
                    Place::Base(i) => self.files[i].length()?,
                    Place::Payload(i) => Self::selected(&mut self.payloads, i)?.0.length()?,
                };
            }
        }
        for item in &self.changed {
            match *item {
                Place::Base(i) => self.files[i].verify(&self.container)?,
                Place::Payload(i) => {
                    let (pin, container) = Self::selected(&mut self.payloads, i)?;
                    pin.verify(container)?;
                }
            }
        }
        self.changed.clear();
        Ok(())
    }

    fn try_close_for_retirement(mut self) -> Result<GroupClosure<Self>> {
        let results = [self.sync_all(), self.stop_writeback()];
        match super::finish(results, std::convert::identity) {
            Err(StoreFailure::OutputFull) => return Ok(GroupClosure::Pending(self)),
            other => other?,
        }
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
