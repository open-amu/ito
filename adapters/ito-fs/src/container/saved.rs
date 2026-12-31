//! Resolve visible names under the pinned output. Discovery can suggest a
//! leaf only. The original parent, file object and stamp authorize every pin.

mod allocate;
mod search;
#[cfg(test)]
mod tests;

use super::{
    Container, File, OpenMode, Result, Stamp, StoreFailure, check_private, directory, entry_exists,
    identity, open_file,
};
use crate::{guard::Guard, os, root::Anchor};
use ito_ports::files::{Artifact, FileId, Manifest, Payload, SavedFile};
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

    pub(crate) fn locate(&self, payload: &Payload) -> Result<String> {
        self.output().locate(payload)
    }

    pub(crate) fn open_saved(
        &self,
        path: &str,
        file: FileId,
        artifact: &Artifact,
        mode: OpenMode,
    ) -> Result<File> {
        self.output().open(path, file, artifact, mode)
    }

    pub(crate) fn saved_missing(&self, path: &str) -> Result<bool> {
        self.check()?;
        let (parent, leaf) = self.output().parent(path)?;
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
        let names = output.locations(files)?;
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

    fn file_stamp(&self, parent: &File, file: FileId, artifact: &Artifact) -> Result<Stamp> {
        Ok(Stamp::saved(
            self.anchor.token(),
            self.token,
            identity(parent)?.inode(),
            file,
            artifact.identity,
        ))
    }

    fn folder(&self, parent: &File, name: &str, component: Option<&str>) -> Result<File> {
        let folder = existing(parent, name, directory(parent, name.as_ref()))?;
        check_private(&folder, identity(parent)?.device())?;
        self.folder_stamp(parent)?
            .verify_folder(&folder, component)?;
        Ok(folder)
    }

    fn parent<'a>(&self, path: &'a str) -> Result<(File, &'a str)> {
        if path.encode_utf16().count() > self.anchor.payload_units() {
            return Err(StoreFailure::OutOfRange);
        }
        let mut parent = os::reopen_directory(self.anchor.downloads()?)?;
        let mut parts = path.split('/');
        let leaf = parts.next_back().ok_or(StoreFailure::InvalidPlan)?;
        for name in parts {
            parent = self.folder(&parent, name, None)?;
        }
        Ok((parent, leaf))
    }

    fn open(&self, path: &str, file: FileId, artifact: &Artifact, mode: OpenMode) -> Result<File> {
        let (parent, leaf) = self.parent(path)?;
        let handle = existing(&parent, leaf, open_file(&parent, leaf, mode))?;
        self.file_stamp(&parent, file, artifact)?.verify(&handle)?;
        Ok(handle)
    }
}
