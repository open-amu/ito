//! The writer lock excludes competing write handles. The independent
//! group guard outlives every pinned file, including across subtree moves.

mod payload;
mod saved;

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
    os::{
        LeaseMode, OpenMode, check_identity, check_private, directory, entry_exists, identity,
        open_file,
    },
    root::Anchor,
    stamp::Stamp,
};

pub(super) struct Container {
    directory: File,
    // The pinned directory keeps this identity until it is closed.
    object: Object,
    name: String,
    stamp: Stamp,
    manifest: Manifest,
    guard: Guard,
}

#[derive(Clone, Copy)]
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
    // An ordinary payload descriptor or pending selection needs only the
    // drain guard. A read group must also share the writer's exclusion lock.
    pub(super) fn open(
        anchor: Arc<Anchor>,
        manifest: &Manifest,
        writer_lock: Option<LeaseMode>,
    ) -> Result<Self> {
        let guard = Guard::share(anchor, manifest)?;
        Self::held(guard, manifest, writer_lock)
    }

    pub(super) fn held(
        guard: Guard,
        manifest: &Manifest,
        writer_lock: Option<LeaseMode>,
    ) -> Result<Self> {
        #[cfg(windows)]
        guard.check_paths(manifest)?;
        let root = guard.check()?;
        let name = manifest.name();
        let directory = directory(root, name.as_ref())?;
        check_private(&directory, identity(root)?.device())?;
        let stamp = Stamp::container(manifest.root, &name);
        stamp.verify(&directory)?;
        if let Some(mode) = writer_lock {
            guard.lock_writer(&directory, mode)?;
        }
        Ok(Self {
            object: identity(&directory)?,
            directory,
            name,
            stamp,
            manifest: manifest.clone(),
            guard,
        })
    }

    pub(super) fn registration(&self) -> &Arc<Anchor> {
        self.guard.anchor()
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

    pub(super) fn is_lease_pending(&self) -> bool {
        matches!(
            self.check_lease(),
            Err(StoreFailure::Unauthorized | StoreFailure::Unavailable | StoreFailure::Busy)
        )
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
            Member::Base(index) => {
                Stamp::artifact(&self.name, self.manifest.artifacts.len(), index, artifact)
            }
            Member::Payload(file_id) => Stamp::payload(&self.name, file_id, artifact),
        };
        stamp.verify(&file)?;
        Ok(file)
    }
}
