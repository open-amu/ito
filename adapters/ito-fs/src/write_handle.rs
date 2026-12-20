//! A driver receives the entire verified group or no writable file at all.
//! Failed appends may already have written bytes and must not be replayed.

use std::{fs::File, io::Write, path::Path, sync::Arc};

use ito_ports::{
    files::{Artifact, Manifest},
    store::{ProfileId, StoreFailure},
};

use crate::{
    Result,
    container::{Access, Container},
    root::Anchor,
};

/// One driver owns a private container lock and up to MAX_TARGETS file
/// handles. Drop cancels the lease without reporting flush errors. Prefer
/// explicit close on a normal stop.
#[must_use]
pub struct WriteHandle {
    files: Vec<(Artifact, File)>,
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
            files.push((
                artifact.clone(),
                container.pin(index, artifact, Access::Write)?,
            ));
        }
        container.check()?;
        Ok(Self { files, container })
    }

    /// Append to a verified target in manifest order. On OutcomeUnknown
    /// reconcile against the file before deciding whether to append again.
    pub fn write_all(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        let (artifact, file) = self.files.get_mut(index).ok_or(StoreFailure::OutOfRange)?;
        self.container.verify(index, artifact, file)?;
        file.write_all(bytes)
            .map_err(|_| StoreFailure::OutcomeUnknown)
    }

    /// Flush every member, report the first error and release the group.
    pub fn close(self) -> Result<()> {
        finish(&self.files, |(_, file)| {
            file.sync_all().map_err(|_| StoreFailure::OutcomeUnknown)
        })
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
