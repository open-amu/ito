//! Pending selections share the original drain lock but have no independent
//! write capability. Only the exclusive directory owner may install one.

use std::sync::Arc;

use ito_ports::{
    files::{FileId, ManagedPayload, Manifest, Payload},
    store::StoreFailure,
};

use super::finish;
use crate::{
    Result,
    container::{Access, Container},
    pin::Pin,
    root::Anchor,
};

/// Pins up to MAX_TARGETS selected files for one transfer to a
/// [crate::WriteHandle]. Drop cancels an unused transfer. A pending transfer
/// blocks drain, including after the host exits.
///
/// ```
/// use ito_fs::{PayloadHandle, WriteHandle};
/// fn install(writer: &mut WriteHandle, pins: PayloadHandle) {
///     let _ = writer.install_payloads(pins);
/// }
/// ```
///
/// ```compile_fail
/// use ito_fs::{PayloadHandle, WriteHandle};
/// fn install(writer: &mut WriteHandle, pins: PayloadHandle) {
///     let _ = pins.files;
///     let _ = writer.install_payloads(pins);
/// }
/// ```
#[must_use]
pub struct PayloadHandle {
    files: Vec<Pin<FileId>>,
    container: Container,
}

impl PayloadHandle {
    pub(crate) fn open(anchor: Arc<Anchor>, base: &Manifest, payloads: &[Payload]) -> Result<Self> {
        let container = Container::extension(anchor, base, payloads)?;
        let mut files = Vec::with_capacity(payloads.len());
        for payload in payloads {
            files.push(Pin::open(
                &container,
                payload.file_id,
                &payload.artifact,
                Access::Write,
            )?);
        }
        container.check()?;
        Ok(Self { files, container })
    }

    pub(super) fn check(&self, owner: &Container) -> Result<()> {
        owner.check_same(&self.container)?;
        for file in &self.files {
            file.verify(&self.container)?;
        }
        Ok(())
    }

    fn slot(&self, file_id: FileId) -> Result<usize> {
        self.files
            .binary_search_by_key(&file_id.get(), |file| file.member().get())
            .map_err(|_| StoreFailure::Unauthorized)
    }

    pub(super) fn length(&self, file_id: FileId) -> Result<u64> {
        self.files[self.slot(file_id)?].length()
    }

    // This borrow cannot outlive the installed selection. Only its owner
    // can use the pin, and detaching the selection requires exclusive access.
    pub(super) fn selected(&mut self, file_id: FileId) -> Result<(&mut Pin<FileId>, &Container)> {
        let slot = self.slot(file_id)?;
        Ok((&mut self.files[slot], &self.container))
    }

    pub(super) fn sync_pins(&mut self) -> Result<()> {
        finish(&mut self.files, Pin::sync)
    }

    pub(super) fn audit(&self) -> Result<()> {
        finish(&self.files, |file| file.verify(&self.container))
    }

    pub(super) fn has_missing_members(&self) -> Result<bool> {
        Pin::has_missing_members(&self.files, &self.container)
    }

    pub(super) fn verify_displaced(&self) -> Result<()> {
        self.files.iter().try_for_each(Pin::verify_displaced)
    }

    /// Audit and flush every file and return the first failure before
    /// relinquishing the group lock. Inspect uncertain writes before retrying.
    pub fn close(mut self) -> Result<()> {
        self.sync_pins().and(self.audit())
    }
}

impl ManagedPayload for PayloadHandle {
    fn matches(&self, selected: &[FileId]) -> bool {
        self.files
            .iter()
            .map(Pin::member)
            .eq(selected.iter().copied())
    }

    fn try_close_uninstalled(mut self) -> Result<Option<Self>> {
        match self.sync_pins() {
            Err(StoreFailure::OutputFull) => return Ok(Some(self)),
            other => other?,
        }
        // An unused pin never served a transfer. Its name can disappear
        // without invalidating closure under the original root and lease.
        let audit = match self.audit() {
            Err(StoreFailure::Unauthorized) => self.container.check_lease(),
            result => result,
        };
        match audit {
            Err(StoreFailure::Unauthorized | StoreFailure::Unavailable | StoreFailure::Busy) => {
                Ok(Some(self))
            }
            result => result.map(|()| None),
        }
    }

    fn close(self) -> Result<()> {
        self.close()
    }
}
