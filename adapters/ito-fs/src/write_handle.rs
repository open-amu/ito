//! A driver receives the entire verified group or no writable file at all.
//! A failed write may already have changed bytes and must be reconciled.

mod managed;
mod payload;
mod positioned;
mod retirement;
#[cfg(any(windows, test))]
mod writeback;

pub use payload::PayloadHandle;

use std::{collections::BTreeSet, path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, ManagedWrite, Manifest, PayloadInstallation},
    store::{ProfileId, StoreFailure},
};

use crate::{
    Result,
    container::{Access, Container},
    os::LeaseMode,
    pin::{Pin, Place, Window},
    root::Anchor,
};

/// One driver owns a private directory lock, a base group and at most one
/// installed selection. Both share a limited set of open files. On Windows
/// the writer owns at most one more file and a worker for early writeback.
/// Drop joins it without reporting errors. Prefer explicit close. If early
/// writeback fails, retire this writer and reconcile before reopening.
///
/// Positioned operations check physical ownership and transfer a nonempty
/// interval whose exclusive end fits in i64. The driver enforces logical
/// lengths, tracks written coverage and verifies hashes. A successful read
/// can include zeros from a sparse hole and grants no access to clients.
#[must_use]
pub struct WriteHandle {
    // Drop joins the worker before releasing any original pin or lease.
    #[cfg(windows)]
    writeback: writeback::Writeback,
    changed: BTreeSet<Place>,
    // A failed selection change revokes transfer authority without
    // surrendering custody of an unsynced file.
    blocked: Option<StoreFailure>,
    files: Vec<Pin>,
    payloads: Option<PayloadHandle>,
    window: Window,
    container: Container,
}

impl WriteHandle {
    /// Reopen a host-authorized manifest in an independent driver process.
    /// Requires an existing profile seal and custody of the exact objects.
    /// The caller must check durable dispatch authority before handing off.
    pub fn attach(path: &Path, profile: ProfileId, manifest: &Manifest) -> Result<Self> {
        Self::open(Anchor::attach(path, profile)?, manifest)
    }

    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        let container = Container::open(anchor, manifest, Some(LeaseMode::Exclusive))?;
        let (window, files) = Window::base(&container, manifest, Access::Write, 0)?;
        container.check()?;
        Ok(Self {
            #[cfg(windows)]
            writeback: writeback::Writeback::default(),
            window,
            changed: BTreeSet::new(),
            blocked: None,
            files,
            payloads: None,
            container,
        })
    }

    fn transfers(&self) -> Result<()> {
        self.blocked.map_or(Ok(()), Err)
    }

    // Preserve an uncertain error across all later calls. A retirement can
    // still sync other dirty members, but can never certify this writer.
    fn checked(&mut self, result: Result<()>) -> Result<()> {
        if result == Err(StoreFailure::OutcomeUnknown) {
            self.blocked = Some(StoreFailure::OutcomeUnknown);
        }
        if self.blocked == Some(StoreFailure::OutcomeUnknown) {
            return Err(StoreFailure::OutcomeUnknown);
        }
        result
    }

    fn check_writeback(&mut self) -> Result<()> {
        self.transfers()?;
        #[cfg(windows)]
        self.writeback.check()?;
        Ok(())
    }

    fn stop_writeback(&mut self) -> Result<()> {
        #[cfg(windows)]
        self.writeback.stop()?;
        Ok(())
    }

    /// Append to a verified target in manifest order. On OutputFull or OutcomeUnknown
    /// reconcile against the file before deciding whether to append again.
    pub fn write_all(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        self.touch(Place::Base(index), true)?;
        self.files
            .get_mut(index)
            .ok_or(StoreFailure::OutOfRange)?
            .append(&self.container, bytes)
    }

    /// Consume the selection authorized for this writer under its existing
    /// writer lock. Stop payload I/O before switching. A failed sync keeps
    /// the original pins fenced. Retry only OutputFull. Otherwise retire
    /// without a seal and inspect the result before resuming.
    pub fn install_payloads(&mut self, payloads: PayloadHandle) -> Result<()> {
        match self.try_install_payloads(payloads)? {
            PayloadInstallation::Installed => Ok(()),
            PayloadInstallation::Pending(_) => {
                // The consuming entry has no owner for a pending audit.
                self.forget_payloads();
                Err(StoreFailure::Unavailable)
            }
        }
    }

    /// Report an installed selection. A failed exchange can retain physical
    /// pins without an installed selection. Only retirement releases them
    /// after an uncertain sync.
    pub fn has_payloads(&self) -> bool {
        self.blocked.is_none() && self.payloads.is_some()
    }

    /// Revoke this writer's selected group after stopping payload I/O. Keep
    /// the base lock and auxiliary handles. A failed flush requires inspection
    /// before a restored host can trust the writer again.
    pub fn detach_payloads(&mut self) -> Result<()> {
        self.finish_payload_writes(true)?;
        let audit = self.payloads.as_ref().map_or(Ok(()), PayloadHandle::audit);
        self.forget_payloads();
        audit
    }

    fn finish_payload_writes(&mut self, withdrawing: bool) -> Result<()> {
        let stopped = self.stop_writeback();
        let synced = self
            .payloads
            .as_mut()
            .map_or(Ok(()), PayloadHandle::sync_pins);
        let result = finish([stopped, synced], std::convert::identity);
        if withdrawing && result == Err(StoreFailure::OutputFull) && self.blocked.is_none() {
            self.blocked = Some(StoreFailure::OutputFull);
        }
        self.checked(result)
    }

    fn forget_payloads(&mut self) {
        // Return the allocation only after dropping the corresponding pins.
        self.payloads = None;
        self.blocked = None;
        self.window.detach();
        self.changed.retain(|place| matches!(place, Place::Base(_)));
    }

    fn install(&mut self, mut payloads: PayloadHandle) {
        self.forget_payloads();
        self.window.install(&mut payloads.window);
        self.payloads = Some(payloads);
    }

    /// Append only to an installed file ID after confirming the selection.
    /// As for [Self::write_all], inspect uncertain writes before retrying.
    pub fn write_payload(&mut self, file_id: FileId, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        let slot = self.select(file_id, true, None)?;
        let (file, container) = Self::selected(&mut self.payloads, slot)?;
        file.append(container, bytes)
    }

    /// Flush and audit every member, even after a failure. Keep the pins
    /// alive and withhold checkpoints until a successful flush.
    pub fn flush(&mut self) -> Result<()> {
        self.sync_all().and(self.audit())
    }

    // Sync errors must take precedence over any missing path, including
    // a later file whose sync failed after an earlier one was unlinked.
    fn sync_all(&mut self) -> Result<()> {
        #[cfg(windows)]
        let drained = self.writeback.drain();
        let resident = self.window.resident();
        let synced = finish(resident, |item| match item {
            Place::Base(i) => self.files[i].sync(),
            Place::Payload(i) => Self::selected(&mut self.payloads, i)?.0.sync(),
        });
        #[cfg(windows)]
        let synced = finish([drained, synced], std::convert::identity);
        self.checked(synced)
    }

    fn audit_base(&self) -> Result<()> {
        finish(&self.files, |file| file.verify(&self.container))
    }

    fn audit(&self) -> Result<()> {
        self.transfers()?;
        self.payloads
            .as_ref()
            .map_or(Ok(()), PayloadHandle::audit)
            .and(self.audit_base())
    }

    /// Flush and audit every member, even after a failure. Report the first
    /// error and release all handles. An uncertain flush requires inspection.
    pub fn close(mut self) -> Result<()> {
        self.flush().and(self.stop_writeback())
    }
}

fn finish<T>(
    files: impl IntoIterator<Item = T>,
    mut flush: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut result = Ok(());
    for file in files {
        let next = flush(file);
        // Only a space failure permits another sync at retirement.
        // A second, unrelated I/O failure must keep the writer fenced.
        if result.is_ok() || (result == Err(StoreFailure::OutputFull) && next.is_err()) {
            result = next;
        }
    }
    result
}

#[cfg(test)]
mod tests;
