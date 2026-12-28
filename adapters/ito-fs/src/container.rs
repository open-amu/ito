//! The writer lock excludes competing write handles. The independent
//! group guard outlives every pinned file, including across subtree moves.

mod payload;

use std::{fs::File, sync::Arc};

use ito_ports::{
    files::{Artifact, FileId, FileKind, Manifest},
    store::StoreFailure,
};

use crate::{
    Result,
    guard::Guard,
    manifest::{Parents, resolve},
    object::Object,
    os::{OpenMode, check_identity, check_private, directory, entry_exists, identity, open_file},
    root::Anchor,
    stamp::Stamp,
};

pub(super) struct Container {
    directory: File,
    // The pinned directory keeps this identity until it is closed.
    object: Object,
    name: String,
    stamp: Stamp,
    total: usize,
    guard: Guard,
}

pub(super) enum Access {
    Read,
    Write,
}

pub(super) enum Member {
    Base(usize),
    Payload(FileId),
}

impl Member {
    // Only selected payloads and declared boundary storage need a readable
    // writer pin. Legacy base payloads stay append-only.
    pub(super) fn supports_offsets(&self, kind: FileKind) -> bool {
        match self {
            Self::Base(_) => kind == FileKind::Boundary,
            Self::Payload(_) => kind == FileKind::Payload,
        }
    }
}

impl From<usize> for Member {
    fn from(ordinal: usize) -> Self {
        Self::Base(ordinal)
    }
}

impl From<FileId> for Member {
    fn from(file_id: FileId) -> Self {
        Self::Payload(file_id)
    }
}

impl Container {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest, access: Access) -> Result<Self> {
        let guard = Guard::share(anchor, manifest)?;
        #[cfg(windows)]
        guard.check_paths(manifest)?;
        let root = guard.check()?;
        let name = manifest.name();
        let directory = directory(root, name.as_ref())?;
        check_private(&directory, identity(root)?.device())?;
        let stamp = Stamp::container(manifest.root, &name);
        stamp.verify(&directory)?;
        match access {
            Access::Write => guard.lock_writer(&directory)?,
            Access::Read => {}
        }
        Ok(Self {
            object: identity(&directory)?,
            directory,
            name,
            stamp,
            total: manifest.artifacts.len(),
            guard,
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        let root = self.guard.check()?;
        let current = match directory(root, self.name.as_ref()) {
            Err(StoreFailure::Unavailable) if !entry_exists(root, &self.name)? => {
                return Err(StoreFailure::Unauthorized);
            }
            result => result?,
        };
        check_identity(&current, self.object)?;
        self.stamp.verify(&current)
    }

    // A pause may sync the original descriptors despite changes inside
    // the group. It must still belong to the registered root and lease.
    pub(super) fn check_lease(&self) -> Result<()> {
        self.guard.check().map(drop)
    }

    // Only a missing child of the original root can bypass its path audit.
    // A replacement, including a dangling link, still occupies the name.
    pub(super) fn is_missing(&self) -> Result<bool> {
        Ok(!entry_exists(self.guard.check()?, &self.name)?)
    }

    // A failed member audit cannot prove absence on its own. Recheck the
    // registered container and inspect the name without following links.
    pub(super) fn member_missing(&self, artifact: &Artifact) -> Result<bool> {
        self.check()?;
        let (parent, leaf) = resolve(&self.directory, &artifact.target, Parents::Existing)?;
        Ok(!entry_exists(&parent, leaf)?)
    }

    pub(super) fn check_same(&self, other: &Self) -> Result<()> {
        self.check()?;
        other.check()?;
        check_identity(&other.directory, self.object)
    }

    pub(super) fn lookup(
        &self,
        member: Member,
        artifact: &Artifact,
        access: Access,
    ) -> Result<File> {
        let mode = match access {
            Access::Read => OpenMode::Read,
            Access::Write if member.supports_offsets(artifact.target.kind) => OpenMode::Positioned,
            Access::Write => OpenMode::Append,
        };
        self.lookup_mode(member, artifact, mode)
    }

    pub(super) fn lookup_mode(
        &self,
        member: Member,
        artifact: &Artifact,
        mode: OpenMode,
    ) -> Result<File> {
        let (parent, leaf) = resolve(&self.directory, &artifact.target, Parents::Existing)?;
        let reserved = matches!(member, Member::Payload(_)) || matches!(mode, OpenMode::Audit);
        let file = match open_file(&parent, leaf, mode) {
            // A moved file can still have one link on the original pin.
            // Map only confirmed absence, leaving I/O failures retryable.
            Err(StoreFailure::Unavailable) if reserved && !entry_exists(&parent, leaf)? => {
                return Err(StoreFailure::Unauthorized);
            }
            result => result?,
        };
        let stamp = match member {
            Member::Base(index) => Stamp::artifact(&self.name, self.total, index, artifact),
            Member::Payload(file_id) => Stamp::payload(&self.name, file_id, artifact),
        };
        stamp.verify(&file)?;
        Ok(file)
    }
}
