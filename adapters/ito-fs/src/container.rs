//! The container lock excludes competing writers. Every open file also
//! shares a drain lock so a reader alone can prevent premature release.

use std::{fs::File, sync::Arc};

use ito_ports::files::{Artifact, FileIdentity, Manifest};
use rustix::fs::OFlags;

use crate::{
    Result,
    manifest::{Parents, resolve, validate},
    object::{check_identity, directory, lock_error, open_file},
    root::Anchor,
    stamp::Stamp,
};

pub(super) struct Container {
    directory: File,
    anchor: Arc<Anchor>,
    name: String,
    identity: FileIdentity,
    total: usize,
}

pub(super) enum Access {
    Read,
    Write,
    Drain,
}

impl Container {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest, access: Access) -> Result<Self> {
        validate(manifest)?;
        let root = anchor.verified_root()?;
        check_identity(root, manifest.root)?;
        let directory = directory(root, manifest.name.as_ref())?;
        check_identity(&directory, manifest.container)?;
        match access {
            Access::Write | Access::Drain => directory.try_lock().map_err(lock_error)?,
            Access::Read => {}
        }
        Ok(Self {
            directory,
            anchor,
            name: manifest.name.clone(),
            identity: manifest.container,
            total: manifest.artifacts.len(),
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        let current = directory(self.anchor.verified_root()?, self.name.as_ref())?;
        check_identity(&current, self.identity)
    }

    fn lookup(&self, index: usize, artifact: &Artifact, flags: OFlags) -> Result<File> {
        let (parent, leaf) = resolve(&self.directory, &artifact.target, Parents::Existing)?;
        let file = open_file(&parent, leaf, flags)?;
        check_identity(&file, artifact.identity)?;
        Stamp::new(&self.name, self.total, index, &artifact.target).verify(&file)?;
        Ok(file)
    }

    pub(super) fn pin(&self, index: usize, artifact: &Artifact, access: Access) -> Result<File> {
        let flags = match access {
            Access::Read | Access::Drain => OFlags::RDONLY,
            Access::Write => OFlags::WRONLY | OFlags::APPEND,
        };
        let file = self.lookup(index, artifact, flags)?;
        match access {
            Access::Drain => file.try_lock().map_err(lock_error)?,
            Access::Read | Access::Write => file.try_lock_shared().map_err(lock_error)?,
        }
        Ok(file)
    }

    pub(super) fn verify(&self, index: usize, artifact: &Artifact, file: &File) -> Result<()> {
        self.check()?;
        check_identity(file, artifact.identity)?;
        self.lookup(index, artifact, OFlags::RDONLY)?;
        Ok(())
    }
}

/// The host locks the container and up to MAX_TARGETS files exclusively
/// as proof of zero readers and writers. Retain these until the store
/// commits claim release. Drop cancels the proof.
#[must_use]
pub struct Drain {
    _files: Vec<File>,
    _container: Container,
}

impl Drain {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        let container = Container::open(anchor, manifest, Access::Drain)?;
        let mut files = Vec::with_capacity(manifest.artifacts.len());
        for (index, artifact) in manifest.artifacts.iter().enumerate() {
            files.push(container.pin(index, artifact, Access::Drain)?);
        }
        container.check()?;
        Ok(Self {
            _files: files,
            _container: container,
        })
    }

    /// Release the drain lock, as on drop. This never deletes a file.
    pub fn close(self) {}
}
