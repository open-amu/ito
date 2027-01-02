//! Allocate a private directory per multi-file task. Reuse an earlier
//! directory only under its own stamp. Never truncate an occupied file.

mod batch;
mod spelling;

use super::{Container, File, Output, Result, SavedFile, StoreFailure, identity, os};
pub(super) use batch::Batch;
use ito_ports::{
    files::{Payload, PayloadNames},
    sources::TaskTitle,
};
use spelling::{Directory, Room, available};
use std::collections::HashSet;

impl Container {
    pub(in crate::container) fn allocate(
        &self,
        names: &PayloadNames,
        payloads: &mut [Payload],
    ) -> Result<()> {
        if !names.reserved.is_sorted()
            || names
                .files
                .iter()
                .map(|f| f.file_id)
                .ne(payloads.iter().map(|p| p.file_id))
        {
            return Err(StoreFailure::InvalidPlan);
        }
        let prior = Reserved::new(&names.reserved)?;
        let output = self.output();
        let first = names.files.first().ok_or(StoreFailure::InvalidPlan)?;
        let title = first.path.split_once('/').map(|(name, _)| name);
        if title.is_none() && (names.folder.is_some() || names.files.len() != 1) {
            return Err(StoreFailure::InvalidPlan);
        }
        for file in &names.files {
            if file.path.split_once('/').map(|(name, _)| name) != title {
                return Err(StoreFailure::InvalidPlan);
            }
            SavedFile::check_path(&file.path)?;
        }
        let root = output.anchor.downloads()?;
        let folder = match (&names.folder, title) {
            (Some(name), Some(title)) => {
                TaskTitle::new(name).map_err(|_| StoreFailure::InvalidPlan)?;
                SavedFile::check_path(name)?;
                output.folder(root, name, Some(title))?;
                Some(name.clone())
            }
            (None, Some(title)) => {
                // Keep room for a leaf and its collision suffix. A deep
                // root may leave only the separator and a short leaf.
                let bytes = output.anchor.payload_bytes;
                let reserve = if first.path.len() <= bytes {
                    bytes.saturating_sub(title.len()).min(16)
                } else {
                    bytes.saturating_sub(1).clamp(2, 16)
                };
                let room = output.room("", reserve)?;
                let name = available(root, title, room)?;
                output.create_folder(root, &name, title)?;
                Some(name)
            }
            (None, None) => None,
            (Some(_), None) => return Err(StoreFailure::InvalidPlan),
        };

        // Two storage pages fit one initial commit. Avoid a transaction on
        // each first write for small selections, independently of the number
        // of descriptors the group can retain.
        const BATCH: usize = 256;
        let deferred = output.anchor.file_store().is_some() && payloads.len() > BATCH;
        let mut batch = Batch::default();
        // Keep a small initial set immediately visible. Empty members receive
        // no write request and therefore always need a file at selection.
        const INITIAL: usize = 16;
        for (index, (file, payload)) in names.files.iter().zip(payloads).enumerate() {
            let pending = deferred && index >= INITIAL && file.bytes != 0;
            let (parent, token, path, name) =
                batch.place(&output, folder.as_deref(), &file.path, &prior, pending)?;
            payload.saved = Some(if pending {
                SavedFile {
                    parent: token,
                    identity: payload.artifact.identity,
                    path,
                    inode: None,
                }
            } else {
                output.create(parent, path, &name, payload, payload.artifact.identity)?
            });
            #[cfg(test)]
            super::tests::reservations::after_creation(index + 1);
        }
        Ok(())
    }
}

impl Output<'_> {
    fn room(&self, prefix: &str, reserve: usize) -> Result<Room> {
        Room::new(
            prefix,
            self.anchor.payload_bytes,
            self.anchor.payload_units(),
            reserve,
        )
    }

    fn create_folder(&self, parent: &File, name: &str, component: &str) -> Result<File> {
        let folder = os::create_directory(parent, name)?;
        self.folder_stamp(parent)?
            .install_folder(&folder, component)?;
        os::sync_directory(&folder)?;
        os::sync_directory(parent)?;
        let current = self.folder(parent, name, Some(component))?;
        os::check_identity(&current, identity(&folder)?)?;
        Ok(current)
    }
}

// A pending name is absent from the directory. Carry the same comparison
// rules across later selections and recovery of missing originals.
pub(super) struct Reserved(HashSet<String>);

impl Reserved {
    pub(super) fn new(names: &[String]) -> Result<Self> {
        let mut taken = HashSet::with_capacity(names.len());
        for name in names {
            SavedFile::check_path(name)?;
            taken.insert(spelling::fold(name));
        }
        Ok(Self(taken))
    }

    fn contains(&self, prefix: &str, name: &str) -> bool {
        !self.0.is_empty() && self.0.contains(&spelling::fold(&format!("{prefix}{name}")))
    }
}
