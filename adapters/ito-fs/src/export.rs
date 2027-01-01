//! Reserve a single spelling outside all managed roots. A path digest
//! identifies the request. The pinned parent independently identifies the disk.

mod publish;
mod stage;
pub use stage::ExportStage;

use crate::{
    Result, os,
    root::owner::MARKER,
    stamp::{self, Stamp},
};
use ito_ports::{
    export::ExportProof,
    files::{FileIdentity, SavedFile},
    store::StoreFailure,
};
use sha2::{Digest, Sha256};
use std::{fs::File, path::Path};

/// One export owns the target parent, at most 128 ancestors and a shared
/// exclusion against root registration. Drop releases them without removing
/// any name. Close the stage and finish inspection before releasing the owner.
///
/// ```
/// use ito_fs::ExportTarget;
/// fn key(target: &ExportTarget) -> [u8; 32] { target.destination() }
/// ```
/// ```compile_fail
/// use ito_fs::ExportTarget;
/// fn redirect(target: &mut ExportTarget) { target.leaf = "other".into(); }
/// ```
#[must_use]
pub struct ExportTarget {
    lineage: os::Lineage,
    _lease: File,
    leaf: String,
    temporary: String,
    #[cfg(unix)]
    cancelling: String,
    destination: [u8; 32],
    parent: [u8; 32],
}

fn directory(path: &Path) -> Result<os::Lineage> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(StoreFailure::InvalidPlan);
    }
    if path.as_os_str().len() > 4096 {
        return Err(StoreFailure::OutOfRange);
    }
    os::open_lineage(path.parent().ok_or(StoreFailure::InvalidPlan)?, MARKER)
}

fn parent_key(parent: &File) -> Result<[u8; 32]> {
    let object = os::identity(parent)?;
    let volume = os::volume_id(parent)?;
    Ok(Sha256::new()
        .chain_update(b"ito-export-parent-v1")
        .chain_update(volume.uuid())
        .chain_update(
            volume
                .subvolume()
                .map_or(0, |value| value.get())
                .to_be_bytes(),
        )
        .chain_update(object.inode().to_be_bytes())
        .finalize()
        .into())
}

impl ExportTarget {
    /// Pin the existing private parent of an absolute file. Keep the current
    /// database directory and its reserved sidecar names outside publication.
    /// An existing destination can be inspected but never replaced.
    pub fn open(path: &Path, database: &Path) -> Result<Self> {
        let leaf = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(StoreFailure::InvalidPlan)?;
        SavedFile::check_path(leaf)?;
        let raw = path.as_os_str().as_encoded_bytes();
        if !raw.ends_with(leaf.as_bytes()) {
            return Err(StoreFailure::InvalidPlan);
        }
        #[cfg(windows)]
        ito_winfs_sys::check_path(path).map_err(|_| StoreFailure::InvalidPlan)?;
        let lineage = directory(path)?;
        if leaf.len() > lineage.payload_bytes()
            || leaf.encode_utf16().count() > lineage.payload_units()
        {
            return Err(StoreFailure::OutOfRange);
        }
        let lease = lineage.share_parent()?;
        let parent = os::verified_root(&lineage)?;
        let db = directory(database)?;
        if os::identity(os::verified_root(&db)?)? == os::identity(parent)? {
            return Err(StoreFailure::Unauthorized);
        }
        // All attempts and conservative aliases in this physical parent
        // share one sibling. Its occupant still needs an independent stamp.
        let slot = Sha256::new()
            .chain_update(b"ito-export-sibling-v1")
            .chain_update(crate::manifest::collision_key(leaf)?)
            .finalize();
        let suffix = format!("{slot:x}");
        let target = Self {
            parent: parent_key(parent)?,
            destination: Sha256::digest(raw).into(),
            temporary: format!(".ito-export-{suffix:.32}"),
            #[cfg(unix)]
            cancelling: format!(".ito-cancel-{suffix:.32}"),
            leaf: leaf.to_owned(),
            lineage,
            _lease: lease,
        };
        target.directory()?;
        Ok(target)
    }

    /// Generate a fresh random identity before the first reservation.
    pub fn new_token() -> Result<FileIdentity> {
        stamp::issue()
    }

    /// Stable digest of the requested absolute spelling for receipt matching.
    pub fn destination(&self) -> [u8; 32] {
        self.destination
    }

    /// Bind the directory number and volume independently of the spelling.
    pub fn parent(&self) -> [u8; 32] {
        self.parent
    }

    fn directory(&self) -> Result<&File> {
        let parent = os::verified_root(&self.lineage)?;
        os::check_private(parent, os::identity(parent)?.device())?;
        if os::entry_exists(parent, MARKER)? || parent_key(parent)? != self.parent {
            return Err(StoreFailure::Unauthorized);
        }
        os::check_stamp_absent(parent, os::StampKind::Root)?;
        os::check_stamp_absent(parent, os::StampKind::Artifact)?;
        Ok(parent)
    }

    fn stamp(&self, proof: &ExportProof) -> Stamp {
        Stamp::export(self.destination, self.parent, proof)
    }
}
