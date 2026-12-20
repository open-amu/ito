//! Only payload files are readable. Retain the verified descriptor and
//! its shared drain lock for the entire lifetime of a read lease.

use std::{
    fs::File,
    io::{self, Read},
    sync::Arc,
};

use ito_ports::{
    files::{Artifact, FileKind, Manifest},
    store::StoreFailure,
};

use crate::{
    Result,
    container::{Access, Container},
    root::Anchor,
};

/// A non-clonable read-only payload handle. Drop ends the lease.
#[must_use]
pub struct Reader {
    file: File,
    artifact: Artifact,
    index: usize,
    container: Container,
}

impl Reader {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest, index: usize) -> Result<Self> {
        let artifact = manifest
            .artifacts
            .get(index)
            .ok_or(StoreFailure::OutOfRange)?;
        if artifact.target.kind != FileKind::Payload {
            return Err(StoreFailure::Unauthorized);
        }
        let container = Container::open(anchor, manifest, Access::Read)?;
        let file = container.pin(index, artifact, Access::Read)?;
        container.check()?;
        Ok(Self {
            file,
            artifact: artifact.clone(),
            index,
            container,
        })
    }

    /// Close the handle and release its shared lock.
    pub fn close(self) {}
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.container
            .verify(self.index, &self.artifact, &self.file)
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        self.file.read(buffer)
    }
}
