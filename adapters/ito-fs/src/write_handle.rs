//! A driver receives the entire verified group or no writable file at all.
//! Failed appends may already have written bytes and must not be replayed.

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

    /// Append only to an installed file ID after confirming the selection.
    /// As for [Self::write_all], inspect uncertain writes before retrying.
    pub fn write_payload(&mut self, file_id: FileId, bytes: &[u8]) -> Result<()> {
        self.payloads
            .as_mut()
            .ok_or(StoreFailure::Unauthorized)?
            .append(file_id, bytes)
    }

    /// Flush and audit every member, even after a failure. Report the first
    /// error and release all handles. An uncertain flush requires inspection.
    pub fn close(mut self) -> Result<()> {
        let payloads = self.detach_payloads();
        payloads.and(finish(&self.files, |file| {
            file.sync().and(file.verify(&self.container))
        }))
    }
}

fn finish<T>(files: &[T], mut flush: impl FnMut(&T) -> Result<()>) -> Result<()> {
    let mut result = Ok(());
    for file in files {
        result = result.and(flush(file));
    }
    result
}

#[cfg(test)]
mod tests;
