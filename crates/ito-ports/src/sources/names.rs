//! Recheck bounded display data on both sides of storage. A native slot
//! number identifies a file even when its neighbours are padding.

use super::SourceError;
use crate::files::{MAX_COMPONENT_BYTES, MAX_DEPTH, MAX_PATH_BYTES, portable};
use alloc::{collections::BTreeSet, string::String, vec::Vec};
use core::{fmt, num::NonZeroU8, ops::Deref};
use ito_domain::FileId;

/// An inline title. Charging the size of a row also charges the maximum
/// title, including for a host holding the whole list through catch-up.
///
/// ```
/// use ito_ports::sources::TaskTitle;
/// let name = TaskTitle::new("episode").expect("portable");
/// assert_eq!(&*name, "episode");
/// ```
/// ```compile_fail
/// use ito_ports::sources::TaskTitle;
/// fn replace(name: &mut TaskTitle) { name.bytes = [0; 255]; }
/// ```
#[derive(Clone, Eq, PartialEq)]
pub struct TaskTitle {
    bytes: [u8; MAX_COMPONENT_BYTES],
    length: NonZeroU8,
}

impl TaskTitle {
    /// Check one cleaned component before copying its exact UTF-8.
    pub fn new(value: &str) -> Result<Self, SourceError> {
        let length = u8::try_from(value.len())
            .ok()
            .and_then(NonZeroU8::new)
            .ok_or(SourceError::Limit)?;
        if value.contains('/') || !portable(value) {
            return Err(SourceError::Invalid);
        }
        let mut bytes = [0; MAX_COMPONENT_BYTES];
        bytes[..value.len()].copy_from_slice(value.as_bytes());
        Ok(Self { bytes, length })
    }
}

impl Deref for TaskTitle {
    type Target = str;
    fn deref(&self) -> &str {
        // Construction copies a whole str and its exact byte count together.
        core::str::from_utf8(&self.bytes[..usize::from(self.length.get())]).unwrap_or_default()
    }
}

impl fmt::Debug for TaskTitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskTitle").finish_non_exhaustive()
    }
}

/// A payload's display name. Never use it as proof of ownership.
#[derive(Clone, Eq, PartialEq)]
pub struct FileName {
    /// One-based native slot. Padding has no entry.
    pub file_id: FileId,
    /// Single file title, or path relative to the multi-file title.
    pub path: String,
    /// Logical payload length, including zero.
    pub bytes: u64,
}

/// One authorized read of the accepted names and current selected coverage.
/// A released task has neither files nor coverage.
pub struct FileListing<T = Option<(crate::files::Manifest, Vec<crate::files::Payload>)>> {
    /// The revision against which the host must validate a live observation.
    pub task: ito_domain::Task,
    /// Native slot order, omitting padding.
    pub files: Vec<FileName>,
    /// All retained reservations, including a previous choice. No physical
    /// authority or guarantee that the original spelling still exists.
    pub locations: T,
    /// Verified bytes from the exact seal, or unknown on an unsealed choice.
    pub selected: alloc::sync::Arc<[ito_domain::FileProgress]>,
}

/// Cleaned title and payloads. The extractor resolves platform aliases
/// before construction. Storage must still check actual object identities.
///
/// ```
/// use ito_ports::sources::TorrentNames;
/// fn title(names: &TorrentNames) -> &str { names.title() }
/// ```
/// ```compile_fail
/// use ito_ports::sources::TorrentNames;
/// fn erase(names: &mut TorrentNames) { names.files.clear(); }
/// ```
#[derive(Clone, Eq, PartialEq)]
pub struct TorrentNames {
    title: TaskTitle,
    multi_file: bool,
    files: Vec<FileName>,
}

impl TorrentNames {
    /// Validate native order, relative paths and complete path budgets.
    pub fn new(title: String, multi_file: bool, files: Vec<FileName>) -> Result<Self, SourceError> {
        let title = TaskTitle::new(&title)?;
        // A torrent directory made entirely of hidden slots has a
        // title and no selectable members. Never invent a payload.
        if !multi_file && (files.len() != 1 || files[0].path != *title) {
            return Err(SourceError::Invalid);
        }
        let mut previous = 0;
        let mut paths = BTreeSet::new();
        for file in &files {
            let slot = file.file_id.get();
            if slot <= previous
                || slot > i64::MAX as u64
                || file.bytes > i64::MAX as u64
                || !portable(&file.path)
                || !paths.insert(file.path.as_str())
                || (multi_file
                    && (file.path.len() > MAX_PATH_BYTES - title.len() - 1
                        || file.path.split('/').count() >= MAX_DEPTH))
            {
                return Err(SourceError::Invalid);
            }
            previous = slot;
        }
        if paths.iter().any(|path| {
            path.match_indices('/')
                .any(|(i, _)| paths.contains(&path[..i]))
        }) {
            return Err(SourceError::Invalid);
        }
        Ok(Self {
            title,
            multi_file,
            files,
        })
    }

    /// The immutable name retained after release.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether the torrent declares a directory even for just one file.
    pub fn multi_file(&self) -> bool {
        self.multi_file
    }

    /// All payloads, in increasing native slot order.
    pub fn files(&self) -> &[FileName] {
        &self.files
    }

    /// Move the display strings into the caller's result without a second copy.
    pub fn into_files(self) -> Vec<FileName> {
        self.files
    }
}
