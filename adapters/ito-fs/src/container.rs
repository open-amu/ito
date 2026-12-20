//! The directory lock excludes competing write handles. The independent
//! group guard outlives every pinned file, including across subtree moves.

use std::{fs::File, sync::Arc};

use ito_ports::files::{Artifact, Manifest};
use rustix::fs::OFlags;

use crate::{
    Result,
    guard::Guard,
    manifest::{Parents, resolve},
    object::{check_identity, check_private, directory, identity, lock_error, open_file},
    root::Anchor,
    stamp::Stamp,
};

pub(super) struct Container {
    directory: File,
    name: String,
    stamp: Stamp,
    total: usize,
    guard: Guard,
}

pub(super) enum Access {
    Read,
    Write,
}

impl Container {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest, access: Access) -> Result<Self> {
        let guard = Guard::share(anchor, manifest)?;
        let root = guard.check()?;
        let name = manifest.name();
        let directory = directory(root, name.as_ref())?;
        check_private(&directory, identity(root)?.device)?;
        let stamp = Stamp::container(manifest.root, &name);
        stamp.verify(&directory)?;
        match access {
            Access::Write => directory.try_lock().map_err(lock_error)?,
            Access::Read => {}
        }
        Ok(Self {
            directory,
            name,
            stamp,
            total: manifest.artifacts.len(),
            guard,
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        let current = directory(self.guard.check()?, self.name.as_ref())?;
        check_identity(&current, identity(&self.directory)?)?;
        self.stamp.verify(&current)
    }

    pub(super) fn lookup(&self, index: usize, artifact: &Artifact, access: Access) -> Result<File> {
        let flags = match access {
            Access::Read => OFlags::RDONLY,
            Access::Write => OFlags::WRONLY | OFlags::APPEND,
        };
        let (parent, leaf) = resolve(&self.directory, &artifact.target, Parents::Existing)?;
        let file = open_file(&parent, leaf, flags)?;
        Stamp::artifact(&self.name, self.total, index, artifact).verify(&file)?;
        Ok(file)
    }
}
