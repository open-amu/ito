//! Resolve visible names under the pinned output. Discovery can suggest a
//! leaf only. The original parent, file object and stamp authorize every pin.

mod allocate;
mod replacement;
mod reservation;
mod search;
#[cfg(test)]
mod tests;

use super::{
    Container, File, OpenMode, Result, Stamp, StoreFailure, check_private, directory, entry_exists,
    identity, open_file,
};
use crate::{guard::Guard, os, root::Anchor};
use ito_ports::files::{Artifact, FileId, FileIdentity, FileKind, Manifest, Payload, SavedFile};
use std::sync::Arc;

struct Output<'a> {
    anchor: &'a Anchor,
    token: &'a str,
}

impl Container {
    fn output(&self) -> Output<'_> {
        Output {
            anchor: self.guard.anchor(),
            token: &self.name,
        }
    }

    pub(crate) fn initial_paths(&self, files: &[Payload]) -> Result<Vec<Option<String>>> {
        self.output().lookup(files, search::Lookup::Acquire)
    }

    pub(crate) fn open_saved(
        &self,
        path: &str,
        file: FileId,
        artifact: &Artifact,
        saved: &SavedFile,
        mode: OpenMode,
    ) -> Result<File> {
        self.output().open(path, file, artifact, saved, mode)
    }

    pub(crate) fn saved_missing(&self, saved: &SavedFile) -> Result<bool> {
        self.check()?;
        let (parent, leaf, token) = self.output().parent(&saved.path)?;
        if token != saved.parent {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(!entry_exists(&parent, leaf)?)
    }

    pub(crate) fn locations(
        anchor: Arc<Anchor>,
        base: &Manifest,
        files: &[Payload],
    ) -> Result<Vec<Option<String>>> {
        let guard = Guard::share(anchor, base)?;
        let token = base.name();
        let output = Output {
            anchor: guard.anchor(),
            token: &token,
        };
        let names = output.lookup(files, search::Lookup::Observe)?;
        guard.check()?;
        Ok(names)
    }
}

// Only report a displaced member on confirmed absence. I/O failures and
// competing opens must still reach the host as temporary refusals.
fn existing(parent: &File, leaf: &str, result: Result<File>) -> Result<File> {
    match result {
        Err(StoreFailure::Unavailable) if !entry_exists(parent, leaf)? => {
            Err(StoreFailure::Unauthorized)
        }
        result => result,
    }
}

impl Output<'_> {
    fn folder_stamp(&self, parent: &File) -> Result<Stamp> {
        Ok(Stamp::folder(
            self.anchor.token(),
            self.token,
            identity(parent)?.inode(),
        ))
    }

    fn file_stamp(
        &self,
        parent: &File,
        file: FileId,
        artifact: &Artifact,
        object: FileIdentity,
    ) -> Result<Stamp> {
        Ok(Stamp::saved(
            self.anchor.token(),
            self.token,
            identity(parent)?.inode(),
            file,
            artifact.identity,
            object,
        ))
    }

    fn folder(&self, parent: &File, name: &str, component: Option<&str>) -> Result<File> {
        self.stamped_folder(parent, name, component)
            .map(|(file, _)| file)
    }

    fn stamped_folder(
        &self,
        parent: &File,
        name: &str,
        component: Option<&str>,
    ) -> Result<(File, FileIdentity)> {
        let folder = existing(parent, name, directory(parent, name.as_ref()))?;
        check_private(&folder, identity(parent)?.device())?;
        let token = self
            .folder_stamp(parent)?
            .verify_folder(&folder, component)?;
        Ok((folder, token))
    }

    fn parent<'a>(&self, path: &'a str) -> Result<(File, &'a str, FileIdentity)> {
        if path.encode_utf16().count() > self.anchor.payload_units() {
            return Err(StoreFailure::OutOfRange);
        }
        let mut parent = os::reopen_directory(self.anchor.downloads()?)?;
        let mut token = self.anchor.token();
        let mut parts = path.split('/');
        let leaf = parts.next_back().ok_or(StoreFailure::InvalidPlan)?;
        for name in parts {
            (parent, token) = self.stamped_folder(&parent, name, None)?;
        }
        Ok((parent, leaf, token))
    }

    fn create(
        &self,
        parent: &File,
        path: String,
        name: &str,
        payload: &Payload,
        object: FileIdentity,
    ) -> Result<SavedFile> {
        SavedFile::check_path(&path)?;
        let (current_parent, _, token) = self.parent(&path)?;
        os::check_identity(&current_parent, identity(parent)?)?;
        if payload
            .saved
            .as_ref()
            .is_some_and(|prior| prior.parent != token)
        {
            return Err(StoreFailure::Unauthorized);
        }
        let created = os::create_artifact(parent, name, FileKind::Payload)?;
        #[cfg(test)]
        tests::reservations::before_stamp();
        self.file_stamp(parent, payload.file_id, &payload.artifact, object)?
            .install(&created)?;
        os::sync_file(&created)?;
        os::sync_directory(parent)?;
        let saved = SavedFile {
            parent: token,
            identity: object,
            path,
            inode: Some(
                std::num::NonZeroU128::new(identity(&created)?.inode())
                    .ok_or(StoreFailure::Unauthorized)?,
            ),
        };
        saved.check()?;
        let current = self.open(
            &saved.path,
            payload.file_id,
            &payload.artifact,
            &saved,
            OpenMode::Audit,
        )?;
        os::check_identity(&current, identity(&created)?)?;
        Ok(saved)
    }

    fn open(
        &self,
        path: &str,
        file: FileId,
        artifact: &Artifact,
        saved: &SavedFile,
        mode: OpenMode,
    ) -> Result<File> {
        let (parent, leaf, token) = self.parent(path)?;
        if token != saved.parent {
            return Err(StoreFailure::Unauthorized);
        }
        let handle = existing(&parent, leaf, open_file(&parent, leaf, mode))?;
        self.file_stamp(&parent, file, artifact, saved.identity)?
            .verify(&handle)?;
        Ok(handle)
    }
}
