//! Input inspection needs no profile or session. A stored file list uses
//! the admitted spelling even if a later extractor would decode it differently.

use crate::{
    FileId, FileName, Metainfo, ProfileClient, ProfileError, SourceError, StoreFailure, TaskId,
};
use ito_domain::{FileManifest, ManifestId};
use ito_ports::sources::{MetainfoBytes, MetainfoLayout, SourceList, TorrentNames};
use std::sync::Arc;

/// One parsed torrent, including its discovery inputs. They remain private
/// until protected on admission. Dropping this value releases the input.
///
/// ```
/// use ito_profile::Torrent;
/// assert!(Torrent::parse(b"de").is_err());
/// ```
/// ```compile_fail
/// use ito_profile::Torrent;
/// fn change(t: &mut Torrent, other: Torrent) { t.info = other.info; }
/// ```
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct Torrent {
    pub(crate) info: Original,
    pub(crate) sources: SourceList,
    pub(crate) names: Arc<TorrentNames>,
}

// The application owns this index. Every clone waiting for a permit
// shares exactly one layout even at the slot ceiling.
pub(crate) struct Original {
    pub(crate) bytes: MetainfoBytes,
    layout: FileManifest,
}

impl MetainfoLayout for Original {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        if self.layout.manifest_id() != manifest {
            return Err(SourceError::Invalid);
        }
        Ok((self.bytes.clone(), self.layout.clone()))
    }
}

// A manifest is local to its execution. There is exactly one initial mapping.
pub(crate) const FIRST: ManifestId = ManifestId::new(1).expect("initial manifest");

impl std::fmt::Debug for Torrent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Torrent")
            .field("bytes", &self.info.bytes.bytes().len())
            .field("sources", &self.sources.entries().len())
            .field("files", &self.files().len())
            .finish_non_exhaustive()
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl Torrent {
    /// Reject incomplete v2 proof material before asking the host to select files.
    #[cfg_attr(feature = "bindings", uniffi::constructor)]
    pub fn parse(input: &[u8]) -> Result<Self, ProfileError> {
        let (info, sources) = Metainfo::extract(input)?;
        let (bytes, layout) = info.for_manifest(FIRST)?;
        let names = Arc::new(info.names()?);
        Ok(Self {
            info: Original { bytes, layout },
            sources,
            names,
        })
    }
}

impl Torrent {
    /// Cleaned name, at most 255 UTF-8 bytes.
    pub fn title(&self) -> &str {
        self.names.title()
    }

    /// Display the payloads before admission. File IDs are local to this layout.
    pub fn files(&self) -> &[FileName] {
        self.names.files()
    }
}

/// The caller owns these names. A selection or byte count cannot grant
/// playback. Read through the profile to verify pieces before delivery.
#[derive(Clone, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct FileEntry {
    /// One-based slot from the torrent, excluding padding from the list.
    pub file_id: FileId,
    /// Single file title or path within the multi-file directory.
    pub path: String,
    /// Verified absolute path under this grant. Absent for an unallocated
    /// or missing file, or if a move leaves no usable absolute spelling.
    pub saved_path: Option<std::path::PathBuf>,
    /// The file was allocated but its original identity was not found.
    pub missing: bool,
    /// Logical payload length.
    pub bytes: u64,
    /// Part of the current choice, including a pending change.
    pub selected: bool,
    /// Bytes covered by verified pieces in this file. Unknown until sampled.
    pub verified_bytes: Option<u64>,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// List the authorized files at one revision. An empty list after
    /// release is final. A later request cannot restore erased names.
    pub fn files(&self, task_id: TaskId) -> Result<Vec<FileEntry>, ProfileError> {
        self.shared.call(|| {
            let observe = self.shared.parking.observe(task_id);
            if self.task(task_id)?.is_released() {
                return Ok(Vec::new());
            }
            let output = self.shared.output(task_id)?;
            let root = output.root;
            let listing = self
                .shared
                .files(&root)
                .file_listing(self.scope, task_id)?
                .ok_or(ProfileError::Missing)?;
            let task = &listing.task;
            let selected = observe(task)
                .file_progress(task)
                .unwrap_or(listing.selected);
            let mut progress = selected.iter().peekable();
            let mut locations = listing.locations.into_iter().peekable();
            let mut files = Vec::with_capacity(listing.files.len());
            for file in listing.files {
                let sample = progress.next_if(|p| p.file_id == file.file_id);
                let verified_bytes = sample.and_then(|p| p.verified_bytes);
                if verified_bytes.is_some_and(|n| n > file.bytes) {
                    return Err(StoreFailure::Corrupt.into());
                }
                let location = locations.next_if(|(id, _)| *id == file.file_id);
                let missing = matches!(location, Some((_, None)));
                let saved_path = location
                    .and_then(|(_, path)| path)
                    .filter(|path| root.fits_output(path))
                    .map(|path| {
                        let mut absolute = output.path.clone();
                        absolute.extend(path.split('/'));
                        absolute
                    });
                files.push(FileEntry {
                    saved_path,
                    missing,
                    file_id: file.file_id,
                    path: file.path,
                    bytes: file.bytes,
                    selected: sample.is_some(),
                    verified_bytes,
                });
            }
            if progress.next().is_some() || locations.next().is_some() {
                return Err(StoreFailure::Corrupt.into());
            }
            self.shared.ensure_open()?;
            Ok(files)
        })
    }
}
