//! A driver receives the entire verified group or no writable file at all.
//! A failed write may already have changed bytes and must be reconciled.

mod managed;
mod payload;

pub use payload::PayloadHandle;

use std::{path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, Manifest},
    store::{ProfileId, StoreFailure},
};

use crate::{
    Result,
    container::{Access, Container},
    pin::Pin,
    root::Anchor,
};

/// One driver owns a private directory lock, a base group and at most one
/// installed selection. Each group has up to MAX_TARGETS files. Drop cancels
/// without reporting flush errors. Prefer explicit close on a normal stop.
///
/// Positioned operations check physical ownership and transfer a nonempty
/// interval whose exclusive end fits in i64. The driver enforces logical
/// lengths, tracks written coverage and verifies hashes. A successful read
/// can include zeros from a sparse hole and grants no access to clients.
#[must_use]
pub struct WriteHandle {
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
        let container = Container::open(anchor, manifest, Access::Write)?;
        let mut files = Vec::with_capacity(manifest.artifacts.len());
        for (index, artifact) in manifest.artifacts.iter().enumerate() {
            files.push(Pin::open(&container, index, artifact, Access::Write)?);
        }
        container.check()?;
        Ok(Self {
            files,
            payloads: None,
            container,
        })
    }

    /// Append to a verified target in manifest order. On OutcomeUnknown
    /// reconcile against the file before deciding whether to append again.
    pub fn write_all(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        self.files
            .get_mut(index)
            .ok_or(StoreFailure::OutOfRange)?
            .append(&self.container, bytes)
    }

    /// Read exactly from a boundary file by its base manifest ordinal.
    /// Failure clears the whole buffer, including any partial read. Check
    /// coverage and identity before retrying a short read (Unavailable).
    pub fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.files
            .get_mut(index)
            .ok_or(StoreFailure::OutOfRange)
            .and_then(|file| file.read_at(&self.container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a boundary file by its base manifest ordinal.
    /// On OutcomeUnknown, invalidate coverage and verify before retrying.
    pub fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.files
            .get_mut(index)
            .ok_or(StoreFailure::OutOfRange)?
            .write_at(&self.container, offset, bytes)
    }

    /// Consume the selection authorized for this writer under its existing
    /// directory lock. Stop payload I/O before switching. A failure retires
    /// the old pins and leaves the payload barrier closed. Inspect before
    /// retrying an uncertain flush.
    pub fn install_payloads(&mut self, payloads: PayloadHandle) -> Result<()> {
        self.detach_payloads()?;
        payloads.check(&self.container)?;
        for file in &self.files {
            file.verify(&self.container)?;
        }
        self.payloads = Some(payloads);
        Ok(())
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
        self.payloads.take().map_or(Ok(()), PayloadHandle::close)
    }

    fn selected(&mut self, file_id: FileId) -> Result<(&mut Pin<FileId>, &Container)> {
        self.payloads
            .as_mut()
            .ok_or(StoreFailure::Unauthorized)?
            .selected(file_id)
    }

    /// Append only to an installed file ID after confirming the selection.
    /// As for [Self::write_all], inspect uncertain writes before retrying.
    pub fn write_payload(&mut self, file_id: FileId, bytes: &[u8]) -> Result<()> {
        let (file, container) = self.selected(file_id)?;
        file.append(container, bytes)
    }

    /// Read exactly from a currently installed payload at a file-relative
    /// offset. Failure clears the whole buffer. Recheck coverage and identity
    /// before retrying a short read (Unavailable).
    pub fn read_payload_at(
        &mut self,
        file_id: FileId,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<()> {
        self.selected(file_id)
            .and_then(|(file, container)| file.read_at(container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a currently installed payload at a file-relative
    /// offset. On OutcomeUnknown, invalidate coverage and verify before retrying.
    pub fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        let (file, container) = self.selected(file_id)?;
        file.write_at(container, offset, bytes)
    }

    /// Flush and audit every member, even after a failure. Keep the pins
    /// alive and withhold checkpoints until a successful flush.
    pub fn flush(&mut self) -> Result<()> {
        let payloads = self.payloads.as_mut().map_or(Ok(()), PayloadHandle::flush);
        payloads.and(finish(&mut self.files, |file| file.flush(&self.container)))
    }

    /// Flush and audit every member, even after a failure. Report the first
    /// error and release all handles. An uncertain flush requires inspection.
    pub fn close(mut self) -> Result<()> {
        self.flush()
    }
}

fn finish<T>(
    files: impl IntoIterator<Item = T>,
    mut flush: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut result = Ok(());
    for file in files {
        result = result.and(flush(file));
    }
    result
}

#[cfg(test)]
mod tests;
