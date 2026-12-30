//! A driver receives the entire verified group or no writable file at all.
//! A failed write may already have changed bytes and must be reconciled.

mod managed;
mod payload;
mod positioned;
mod retirement;
#[cfg(any(windows, test))]
mod writeback;

pub use payload::PayloadHandle;

use std::{path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, ManagedWrite, Manifest, PayloadInstallation},
    store::{ProfileId, StoreFailure},
};

use crate::{
    Result,
    container::{Access, Container},
    os::LeaseMode,
    pin::Pin,
    root::Anchor,
};

/// One driver owns a private directory lock, a base group and at most one
/// installed selection. Each group has up to MAX_TARGETS files. On Windows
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
    files: Vec<Pin>,
    payloads: Option<PayloadHandle>,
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
        let mut files = Vec::with_capacity(manifest.artifacts.len());
        for (index, artifact) in manifest.artifacts.iter().enumerate() {
            files.push(Pin::open(&container, index, artifact, Access::Write)?);
        }
        container.check()?;
        Ok(Self {
            #[cfg(windows)]
            writeback: writeback::Writeback::default(),
            files,
            payloads: None,
            container,
        })
    }

    fn check_writeback(&mut self) -> Result<()> {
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
        self.files
            .get_mut(index)
            .ok_or(StoreFailure::OutOfRange)?
            .append(&self.container, bytes)
    }

    /// Consume the selection authorized for this writer under its existing
    /// writer lock. Stop payload I/O before switching. A failure retires
    /// the old pins and leaves the payload barrier closed. Inspect before
    /// retrying an uncertain flush.
    pub fn install_payloads(&mut self, payloads: PayloadHandle) -> Result<()> {
        match self.try_install_payloads(payloads)? {
            PayloadInstallation::Installed => Ok(()),
            PayloadInstallation::Pending(_) => {
                // The consuming entry has no owner for a pending audit.
                self.payloads = None;
                Err(StoreFailure::Unavailable)
            }
        }
    }

    /// Report local descriptor custody only. A driver must also account for
    /// incoming transfers and outstanding jobs before reporting a clean fence.
    pub fn has_payloads(&self) -> bool {
        self.payloads.is_some()
    }

    /// Revoke this writer's selected group after stopping payload I/O. Keep
    /// the base lock and auxiliary handles. A failed flush requires inspection
    /// before a restored host can trust the writer again.
    pub fn detach_payloads(&mut self) -> Result<()> {
        self.stop_writeback()
            .and(self.payloads.take().map_or(Ok(()), PayloadHandle::close))
    }

    fn selected(
        payloads: &mut Option<PayloadHandle>,
        file_id: FileId,
    ) -> Result<(&mut Pin<FileId>, &Container)> {
        payloads
            .as_mut()
            .ok_or(StoreFailure::Unauthorized)?
            .selected(file_id)
    }

    /// Append only to an installed file ID after confirming the selection.
    /// As for [Self::write_all], inspect uncertain writes before retrying.
    pub fn write_payload(&mut self, file_id: FileId, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        let (file, container) = Self::selected(&mut self.payloads, file_id)?;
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
        let payloads = self
            .payloads
            .as_mut()
            .map_or(Ok(()), PayloadHandle::sync_pins);
        let base = finish(&mut self.files, Pin::sync);
        let synced = finish([payloads, base], std::convert::identity);
        #[cfg(windows)]
        let synced = finish([drained, synced], std::convert::identity);
        synced
    }

    fn audit_base(&self) -> Result<()> {
        finish(&self.files, |file| file.verify(&self.container))
    }

    fn audit(&self) -> Result<()> {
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
