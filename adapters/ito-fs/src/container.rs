//! The writer lock excludes competing write handles. The independent
//! group guard outlives every pinned file, including across subtree moves.

use std::{fs::File, sync::Arc};

use ito_ports::{
    files::{Artifact, FileId, FileKind, Manifest, Payload},
    store::StoreFailure,
};

use crate::{
    Result,
    guard::Guard,
    manifest::{Parents, resolve},
    object::Object,
    os::{
        OpenMode, check_identity, check_private, create_artifact, directory, entry_exists,
        identity, open_file, sync_directory, sync_file,
    },
    root::Anchor,
    stamp::{self, Stamp},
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

    // Only a missing child of the original root can bypass its path audit.
    // A replacement, including a dangling link, still occupies the name.
    pub(super) fn is_missing(&self) -> Result<bool> {
        Ok(!entry_exists(self.guard.check()?, &self.name)?)
    }

    /// Extensions share the original drain lock. They never take the exclusive
    /// writer lock away from the writer that already owns the base.
    pub(super) fn extension(
        anchor: Arc<Anchor>,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Self> {
        Payload::check_group(base, payloads)?;
        #[cfg(windows)]
        for payload in payloads {
            anchor.check_target(&payload.artifact.target)?;
        }
        let container = Self::open(anchor, base, Access::Read)?;
        for (index, artifact) in base.artifacts.iter().enumerate() {
            container.lookup(Member::Base(index), artifact, Access::Read)?;
        }
        container.check()?;
        Ok(container)
    }

    pub(super) fn check_same(&self, other: &Self) -> Result<()> {
        self.check()?;
        other.check()?;
        check_identity(&other.directory, self.object)
    }

    pub(super) fn prepare_payloads(
        anchor: Arc<Anchor>,
        base: &Manifest,
        missing: &[FileId],
    ) -> Result<Vec<Payload>> {
        Payload::check_missing(base, missing)?;
        let payloads = missing
            .iter()
            .map(|&file_id| stamp::issue().map(|token| Payload::new(file_id, token)))
            .collect::<Result<Vec<_>>>()?;
        let container = Self::extension(anchor, base, &payloads)?;
        for payload in &payloads {
            container.create_payload(payload)?;
        }
        container.check()?;
        Ok(payloads)
    }

    // The name has been checked against the object's random token. Exclusive
    // creation prevents a prior failed reservation from granting write access.
    fn create_payload(&self, payload: &Payload) -> Result<()> {
        let artifact = &payload.artifact;
        let file = create_artifact(&self.directory, &artifact.target.path, artifact.target.kind)?;
        Stamp::payload(&self.name, payload.file_id, artifact).install(&file)?;
        sync_file(&file)?;
        sync_directory(&self.directory)?;
        let current = self.lookup(Member::Payload(payload.file_id), artifact, Access::Read)?;
        check_identity(&current, identity(&file)?)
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
        let file = match open_file(&parent, leaf, mode) {
            // A missing reserved payload cannot be replaced or retried under
            // its old identity. Keep unrelated I/O errors retryable.
            Err(StoreFailure::Unavailable)
                if matches!(member, Member::Payload(_)) && !entry_exists(&parent, leaf)? =>
            {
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
