//! Allocate a private directory per multi-file task. Reuse an earlier
//! directory only under its own stamp. Never truncate an occupied file.

mod spelling;

use super::{Container, File, Output, Result, SavedFile, StoreFailure, identity, os};
use ito_ports::{
    files::{Payload, PayloadNames},
    sources::TaskTitle,
};
use sha2::{Digest, Sha256};
use spelling::{Room, available, choose};

impl Container {
    pub(in crate::container) fn allocate(
        &self,
        names: &PayloadNames,
        payloads: &mut [Payload],
    ) -> Result<()> {
        if names.reserved.len() > ito_ports::files::MAX_SLOTS
            || !names.reserved.is_sorted()
            || names
                .files
                .iter()
                .map(|f| f.file_id)
                .ne(payloads.iter().map(|p| p.file_id))
        {
            return Err(StoreFailure::InvalidPlan);
        }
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

        for (file, payload) in names.files.iter().zip(payloads) {
            let (parent, path, name) =
                output.place(folder.as_deref(), &file.path, &names.reserved)?;
            payload.saved =
                Some(output.create(&parent, path, &name, payload, payload.artifact.identity)?);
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

    // Keep a fitting full name intact. A suffix can make its final
    // component too long only after the directory lookup. Retry placement
    // with room for the longest suffix, before creating any payload.
    fn place(
        &self,
        top: Option<&str>,
        path: &str,
        prior: &[[u8; 32]],
    ) -> Result<(File, String, String)> {
        let candidate = |minimum| {
            let (parent, prefix, leaf) = self.prepare_parent(top, path, minimum)?;
            let name = self.leaf(&parent, &prefix, leaf, prior, None)?;
            Ok((parent, format!("{prefix}{name}"), name))
        };
        match candidate(1) {
            Err(StoreFailure::OutOfRange) if top.is_some() => candidate(16),
            other => other,
        }
    }

    pub(super) fn leaf(
        &self,
        parent: &File,
        prefix: &str,
        leaf: &str,
        prior: &[[u8; 32]],
        own: Option<&str>,
    ) -> Result<String> {
        let room = self.room(prefix, 0)?;
        let reserved = |candidate: &str| {
            if own == Some(candidate) {
                return false;
            }
            let key = Sha256::new()
                .chain_update(prefix.as_bytes())
                .chain_update(candidate.as_bytes())
                .finalize()
                .into();
            prior.binary_search(&key).is_ok()
        };
        choose(parent, leaf, room, reserved, |_| Ok(None)).map(|(name, _)| name)
    }

    fn prepare_parent<'a>(
        &self,
        top: Option<&str>,
        path: &'a str,
        minimum: usize,
    ) -> Result<(File, String, &'a str)> {
        let root = self.anchor.downloads()?;
        let Some(folder) = top else {
            return Ok((os::reopen_directory(root)?, String::new(), path));
        };
        let mut parts = path.split('/');
        let title = parts.next().ok_or(StoreFailure::InvalidPlan)?;
        let mut parent = self.folder(root, folder, Some(title))?;
        let mut prefix = format!("{folder}/");
        let leaf = parts.next_back().ok_or(StoreFailure::InvalidPlan)?;
        // A relocated root or collision suffix can reduce available space.
        // Discard excess ancestors before shortening the leaf extension.
        let reserve = leaf
            .len()
            .clamp(minimum, 16)
            .checked_add(1)
            .ok_or(StoreFailure::OutOfRange)?;
        for part in parts {
            let Ok(room) = self.room(&prefix, reserve) else {
                break;
            };
            if !room.fits(part) {
                break;
            }
            let (next, existing) = choose(
                &parent,
                part,
                room,
                |_| false,
                |name| match self.folder(&parent, name, Some(part)) {
                    Ok(dir) => Ok(Some(dir)),
                    Err(StoreFailure::Unauthorized) => Ok(None),
                    Err(error) => Err(error),
                },
            )?;
            parent = match existing {
                Some(dir) => dir,
                None => self.create_folder(&parent, &next, part)?,
            };
            prefix.push_str(&next);
            prefix.push('/');
        }
        Ok((parent, prefix, leaf))
    }
}
