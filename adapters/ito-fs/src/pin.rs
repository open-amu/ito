//! Keep descriptor identity separate from persistent artifact tokens.
//! Check the pinned object and the resolved path before each transfer.

use std::{
    fs::File,
    io::{self, Read, Write},
};

use ito_ports::{files::Artifact, store::StoreFailure};

use crate::{
    Result,
    container::{Access, Container},
    object::{Object, check_identity, identity, lock_error},
};

pub(super) struct Pin {
    file: File,
    object: Object,
    artifact: Artifact,
    index: usize,
}

impl Pin {
    pub(super) fn open(
        container: &Container,
        index: usize,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self> {
        let file = container.lookup(index, artifact, access)?;
        file.try_lock_shared().map_err(lock_error)?;
        Ok(Self {
            object: identity(&file)?,
            file,
            artifact: artifact.clone(),
            index,
        })
    }

    pub(super) fn verify(&self, container: &Container) -> Result<()> {
        container.check()?;
        check_identity(&self.file, self.object)?;
        let current = container.lookup(self.index, &self.artifact, Access::Read)?;
        check_identity(&current, self.object)
    }

    pub(super) fn append(&mut self, container: &Container, bytes: &[u8]) -> Result<()> {
        self.verify(container)?;
        self.file
            .write_all(bytes)
            .map_err(|_| StoreFailure::OutcomeUnknown)
    }

    pub(super) fn read(&mut self, container: &Container, bytes: &mut [u8]) -> io::Result<usize> {
        self.verify(container)
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        self.file.read(bytes)
    }

    pub(super) fn sync(&self) -> Result<()> {
        self.file
            .sync_all()
            .map_err(|_| StoreFailure::OutcomeUnknown)
    }
}
