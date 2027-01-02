//! A shared writer lock protects the entire selected group through the last
//! read. Only the original, read-only pins can supply bytes for verification.

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

use ito_ports::{
    files::{FileId, ManagedRead, Manifest, Payload, ReadHandle},
    store::StoreFailure,
};

use crate::{
    Result,
    container::{Access, Container},
    os::LeaseMode,
    pin::{Pin, Place, Window},
    root::Anchor,
};

/// Base and selected files share one descriptor budget under the same
/// directory lease. Closing audits both sets and releases all handles, even on
/// failure. Dropping cancels without a final audit. Neither path writes.
///
/// ```
/// use ito_fs::ReadGroup;
/// use ito_ports::files::ReadHandle;
/// fn finish(group: ReadGroup) { let _ = group.close(); }
/// ```
///
/// ```compile_fail
/// use ito_fs::ReadGroup;
/// fn forge(group: ReadGroup) { let _ = ReadGroup { ..group }; }
/// ```
#[must_use]
pub struct ReadGroup {
    base: Vec<Pin>,
    payloads: Vec<Pin<FileId>>,
    window: Window,
    // Release the shared writer and drain locks after every member pin.
    container: Container,
}

impl ReadGroup {
    pub(super) fn open(anchor: Arc<Anchor>, base: &Manifest, payloads: &[Payload]) -> Result<Self> {
        Container::check_payloads(&anchor, base, payloads)?;
        let container = Container::open(anchor, base, Some(LeaseMode::Shared))?;
        Self::pin(container, base, payloads)
    }

    pub(super) fn pin(container: Container, base: &Manifest, payloads: &[Payload]) -> Result<Self> {
        let (mut window, files) = Window::base(&container, base, Access::Read, payloads.len())?;
        let selected = window.payloads(&container, payloads, Access::Read)?;
        let group = Self {
            window,
            base: files,
            payloads: selected,
            container,
        };
        group.check_pins()?;
        Ok(group)
    }

    fn slot(&self, file: FileId) -> Result<usize> {
        self.payloads
            .binary_search_by_key(&file.get(), |pin| pin.member().get())
            .map_err(|_| StoreFailure::Unauthorized)
    }

    // Keep the independent descriptor inside the group lease during a
    // filesystem clone. The caller still verifies the logical bytes.
    #[cfg(unix)]
    pub(super) fn clone_source(&self, file: FileId) -> Result<std::fs::File> {
        self.container.check()?;
        self.payloads[self.slot(file)?].reopen(&self.container, crate::os::OpenMode::Read)
    }

    // A member refusal is conclusive only under the original root and lease.
    // Retry an unavailable lease, but keep descriptor pressure as Busy.
    fn audit_failure(&self, error: StoreFailure) -> StoreFailure {
        if error == StoreFailure::Unauthorized && self.is_lease_pending() {
            return StoreFailure::Unavailable;
        }
        error
    }
}

impl ReadHandle for ReadGroup {
    fn close(self) -> Result<()> {
        self.check_pins()
    }
}

impl ManagedRead for ReadGroup {
    fn check_pins(&self) -> Result<()> {
        self.base
            .iter()
            .try_for_each(|pin| pin.verify(&self.container))
            .and_then(|()| {
                self.payloads
                    .iter()
                    .try_for_each(|pin| pin.verify(&self.container))
            })
            .map_err(|error| self.audit_failure(error))
    }

    fn is_lease_pending(&self) -> bool {
        self.container.is_lease_pending()
    }

    fn payload_length(&self, file: FileId) -> Result<u64> {
        self.payloads[self.slot(file)?]
            .audit_length(&self.container)
            .map_err(|error| self.audit_failure(error))
    }

    fn boundary_length(&self, index: usize) -> Result<u64> {
        let pin = self.base.get(index).ok_or(StoreFailure::OutOfRange)?;
        if !pin.supports_offsets() {
            return Err(StoreFailure::Unauthorized);
        }
        pin.audit_length(&self.container)
            .map_err(|error| self.audit_failure(error))
    }

    fn read_payload_at(&mut self, file: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.slot(file)
            .and_then(|slot| {
                crate::pin::check_range(offset, bytes.len())?;
                self.window.touch(
                    Place::Payload(slot),
                    &self.container,
                    Access::Read,
                    false,
                    &mut self.base,
                    &mut self.payloads,
                )?;
                let pin = &mut self.payloads[slot];
                pin.invalidate_audit();
                pin.read_at(&self.container, offset, bytes)
            })
            .map_err(|error| self.audit_failure(error))
            .inspect_err(|_| bytes.fill(0))
    }

    fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.window
            .touch(
                Place::Base(index),
                &self.container,
                Access::Read,
                false,
                &mut self.base,
                &mut self.payloads,
            )
            .and_then(|()| {
                let pin = &mut self.base[index];
                pin.invalidate_audit();
                pin.read_at(&self.container, offset, bytes)
            })
            .map_err(|error| self.audit_failure(error))
            .inspect_err(|_| bytes.fill(0))
    }
}
