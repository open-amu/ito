//! Only identities in the current content manifest may enter a selection.
//! A requested selection still needs a correlated priority readback.

mod confirmation;
mod progress;
mod version;

use alloc::{sync::Arc, vec, vec::Vec};

use crate::{DomainError, FileId, FileManifest, ManifestId};
pub use confirmation::{Completion, ConfirmedSelection};
pub use progress::{FileProgress, SelectionProgress};
pub use version::{SelectionKey, SelectionVersion};

/// Immutable requested payload set in canonical file identity order.
///
/// ```
/// use ito_domain::Selection;
/// fn count(selection: &Selection) -> usize { selection.files().len() }
/// ```
///
/// ```compile_fail
/// use ito_domain::Selection;
/// fn count(selection: &Selection) -> usize { selection.files().len() }
/// fn forge(selection: &mut Selection) { selection.files = selection.files().into(); }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    manifest: FileManifest,
    selection_version: SelectionVersion,
    files: Arc<[FileId]>,
}

impl Selection {
    /// Resolve an initial user choice against the observed manifest. No
    /// selection represents the metadata-only stage. Empty sets are invalid.
    pub fn new(
        manifest: &FileManifest,
        manifest_id: ManifestId,
        files: &[FileId],
    ) -> Result<Self, DomainError> {
        if manifest.manifest_id() != manifest_id {
            return Err(DomainError::ManifestChanged);
        }
        Ok(Self {
            manifest: manifest.clone(),
            selection_version: SelectionVersion::INITIAL,
            files: canonical(manifest, files)?,
        })
    }

    /// Replace a whole set atomically. Reordering the same files does not
    /// change the version. A changed manifest requires user reconfirmation.
    pub fn replace(
        &self,
        manifest_id: ManifestId,
        expected: SelectionVersion,
        files: &[FileId],
    ) -> Result<Self, DomainError> {
        self.check_request(manifest_id, expected)?;
        let files = canonical(&self.manifest, files)?;
        if files == self.files {
            return Ok(self.clone());
        }
        Ok(Self {
            manifest: self.manifest.clone(),
            selection_version: expected.next()?,
            files,
        })
    }

    /// Propose a new command after a definitive refusal, even for the same
    /// files. Supply [`Task::latest_selection`](crate::Task::latest_selection)
    /// so an earlier effective choice cannot cause a version to be reused.
    pub fn after_rejection(
        manifest: &FileManifest,
        latest: SelectionKey,
        files: &[FileId],
    ) -> Result<Self, DomainError> {
        let mut choice = Self::new(manifest, latest.manifest_id, files)?;
        choice.selection_version = latest.selection_version.next()?;
        Ok(choice)
    }

    /// Request a fresh verification of the confirmed files after pausing
    /// the writer. Pass [`Task::latest_selection`](crate::Task::latest_selection)
    /// from the same task, including versions consumed by rejected changes.
    /// Submit through the normal selection path and await a new confirmation.
    /// Reload on conflict. A changed manifest requires user reconfirmation.
    pub fn for_recheck(&self, latest: SelectionKey) -> Result<Self, DomainError> {
        if latest.manifest_id != self.manifest_id() {
            return Err(DomainError::ManifestChanged);
        }
        if latest.selection_version.get() < self.selection_version.get() {
            return Err(DomainError::SelectionConflict);
        }
        Ok(Self {
            selection_version: latest.selection_version.next()?,
            ..self.clone()
        })
    }

    /// Rebuild an immutable request from an independently verified version
    /// chain. Reject noncanonical sets rather than correcting stored order.
    pub fn rebuild(
        manifest: &FileManifest,
        selection_version: SelectionVersion,
        files: &[FileId],
    ) -> Result<Self, DomainError> {
        let mut choice = Self::new(manifest, manifest.manifest_id(), files)?;
        if choice.files() != files {
            return Err(DomainError::InvalidSelection);
        }
        choice.selection_version = selection_version;
        Ok(choice)
    }

    /// Full immutable layout required to check a priority reply.
    pub fn manifest(&self) -> &FileManifest {
        &self.manifest
    }

    /// Correlation key scoped to the owning execution.
    pub fn key(&self) -> crate::SelectionKey {
        crate::SelectionKey {
            manifest_id: self.manifest_id(),
            selection_version: self.selection_version,
        }
    }

    /// Content identity to correlate with the backend observation.
    pub fn manifest_id(&self) -> ManifestId {
        self.manifest.manifest_id()
    }

    /// Orders accepted requests, including a new command after rejection.
    pub const fn selection_version(&self) -> SelectionVersion {
        self.selection_version
    }

    /// Stable identities, independent of the driver's slot order.
    pub fn files(&self) -> &[FileId] {
        &self.files
    }

    /// Resolve against the *current* mapping, even if the host accidentally
    /// reused an identity. Padding and unselected payloads always remain off.
    pub fn priorities(&self, current: &FileManifest) -> Result<Vec<bool>, DomainError> {
        if current != &self.manifest {
            return Err(DomainError::ManifestChanged);
        }
        let mut enabled = vec![false; current.slot_count()];
        for &file_id in self.files() {
            enabled[current.file(file_id)?.driver_index()] = true;
        }
        Ok(enabled)
    }

    fn check_request(
        &self,
        manifest_id: ManifestId,
        expected: SelectionVersion,
    ) -> Result<(), DomainError> {
        if self.manifest_id() != manifest_id {
            return Err(DomainError::ManifestChanged);
        }
        if self.selection_version != expected {
            return Err(DomainError::SelectionConflict);
        }
        Ok(())
    }
}

fn canonical(manifest: &FileManifest, files: &[FileId]) -> Result<Arc<[FileId]>, DomainError> {
    if files.is_empty() || files.len() > manifest.slot_count() {
        return Err(DomainError::InvalidSelection);
    }
    let mut ordered = files.to_vec();
    ordered.sort_unstable_by_key(|file_id| file_id.get());
    if ordered.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(DomainError::InvalidSelection);
    }
    for &file_id in &ordered {
        manifest.file(file_id)?;
    }
    Ok(ordered.into())
}

#[cfg(test)]
mod tests;
