//! Only payload files are readable. Retain the verified descriptor and
//! its shared drain lock for the entire lifetime of a read lease.

use std::{
    io::{self, Read},
    sync::Arc,
};

use ito_ports::{
    files::{FileKind, Manifest, ReadHandle},
    store::StoreFailure,
};

use crate::{
    Result,
    container::{Access, Container},
    pin::Pin,
    root::Anchor,
};

/// A non-clonable read-only payload handle. Drop ends the lease.
#[must_use]
pub struct Reader {
    file: Pin,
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
        let file = Pin::open(&container, index, artifact, Access::Read)?;
        container.check()?;
        Ok(Self { file, container })
    }

    /// Audit this descriptor and its path before releasing the group lock.
    pub fn close(self) -> Result<()> {
        self.file.verify(&self.container)
    }
}

impl ReadHandle for Reader {
    fn close(self) -> Result<()> {
        self.close()
    }
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(&self.container, buffer)
    }
}
