//! Host registration is exclusive. Child leases keep the root and its
//! ancestors pinned without delaying a same-profile host restart.

mod inventory;
mod owner;
#[cfg(all(test, unix))]
mod tests;

use std::{fs::File, path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, FileIdentity, FileRoot, Manifest, Payload, PayloadRoot, Target},
    store::{ProfileId, StoreFailure},
};

use crate::{
    Drain, PayloadGuard, PayloadHandle, ReadGroup, Reader, Result, WriteHandle,
    container::Container,
    manifest,
    object::Object,
    os::{self, Lineage, check_identity, check_private, identity},
    stamp,
};

/// Create only the last component of an absolute path for application state
/// or a future managed root. Choose a trusted parent outside registered roots.
/// The new directory starts empty, with owner-only Unix permissions or a
/// protected Windows ACL. There is no registration, seal or surviving lock.
/// Existing entries and links are refused. A sync or verification failure
/// can leave a directory behind. Inspect it before retrying.
pub fn create_private_directory(path: &Path) -> Result<()> {
    let lineage = os::create_lineage(path, owner::MARKER)?;
    let directory = os::verified_root(&lineage)?;
    check_private(directory, identity(directory)?.device())?;
    os::check_empty(directory)
}

/// The host owns one private directory and at most 128 ancestors. Close
/// or drop releases the host lock. Child leases keep their own pins.
#[must_use]
pub struct Root {
    anchor: Arc<Anchor>,
    _registration: os::Registration,
}

impl Root {
    /// Register an existing absolute directory. First registration requires an
    /// empty, locally owned directory without untrusted write permissions.
    /// Windows requires local NTFS with persistent ACLs and named streams.
    /// Unix requires local advisory locks, extended attributes and a stable
    /// filesystem UUID. On Linux choose XFS, ext4 or Btrfs with the required
    /// descriptor queries. Unsupported roots return Unavailable. Retry Busy
    /// after the other host closes. Leave unexpected or partial seals intact
    /// for inspection. Closing preserves the original profile's ownership.
    pub fn register(path: &Path, profile: ProfileId) -> Result<Self> {
        let lineage = os::open_lineage(path, owner::MARKER)?;
        Self::register_lineage(lineage, profile, false)
    }

    /// Create the final component of an absolute Windows path with a protected
    /// DACL and register it. Existing entries are refused without changing ACLs.
    /// Failure can leave a directory or partial seal. Inspect it before retrying
    /// registration. Close the returned root to release the host lock.
    #[cfg(windows)]
    pub fn create_and_register(path: &Path, profile: ProfileId) -> Result<Self> {
        let lineage = os::create_lineage(path, owner::MARKER)?;
        Self::register_lineage(lineage, profile, false)
    }

    /// Return the Windows directory flag observed at registration. It is
    /// diagnostic only and never relaxes name collision checks.
    #[cfg(windows)]
    pub fn case_sensitive(&self) -> bool {
        self.anchor.lineage.case_sensitive()
    }

    /// Register a dedicated download directory at profile creation.
    /// Create only a missing last component. Never convert an old seal.
    pub fn register_downloads(path: &Path, profile: ProfileId) -> Result<Self> {
        let lineage = os::register_lineage(path, owner::MARKER)?;
        Self::register_lineage(lineage, profile, true)
    }

    /// Acquire an existing download root before opening or restoring its
    /// database. None identifies an empty, never registered directory.
    /// InvalidPlan identifies an incompatible standalone layout.
    pub fn open_downloads(path: &Path) -> Result<Option<Self>> {
        let lineage = os::open_lineage(path, owner::MARKER)?;
        let registration = os::registration(&lineage)?;
        let root = os::verified_root(&lineage)?;
        check_private(root, identity(root)?.device())?;
        if !owner::registered(root)? {
            return Ok(None);
        }
        let (profile, _) = owner::inspect(root)?;
        let anchor = Anchor::open(lineage, profile)?;
        if anchor.internal.is_none() {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(Some(Self {
            anchor,
            _registration: registration,
        }))
    }

    fn register_lineage(lineage: Lineage, profile: ProfileId, downloads: bool) -> Result<Self> {
        let registration = os::registration(&lineage)?;
        let root = os::verified_root(&lineage)?;
        check_private(root, identity(root)?.device())?;
        owner::register(root, profile, downloads)?;
        let anchor = Anchor::open(lineage, profile)?;
        if downloads && anchor.internal.is_none() {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(Self {
            anchor,
            _registration: registration,
        })
    }

    /// Release registration. Outstanding child leases retain their own locks.
    pub fn close(self) {}

    /// Is there room for this verified relative spelling in an external
    /// absolute path? A length check confers no authority over the file.
    pub fn fits_output(&self, path: &str) -> bool {
        path.len() <= self.anchor.payload_bytes
            && path.encode_utf16().count() <= self.anchor.payload_units()
    }
}

// A pinned descriptor keeps its identity, so the root's and the seal's
// are read once. The seal stays open to keep its inode from being reused.
pub(super) struct Anchor {
    lineage: Lineage,
    pub(super) payload_bytes: usize,
    profile: ProfileId,
    root: Object,
    _seal: File,
    internal: Option<(File, Object)>,
    sealed: Object,
    token: FileIdentity,
}

impl Anchor {
    pub(super) fn attach(path: &Path, profile: ProfileId) -> Result<Arc<Self>> {
        Self::open(os::open_lineage(path, owner::MARKER)?, profile)
    }

    fn open(lineage: Lineage, profile: ProfileId) -> Result<Arc<Self>> {
        let root = os::verified_root(&lineage)?;
        let object = identity(root)?;
        check_private(root, object.device())?;
        let token = stamp::root_token(root)?;
        let (_, downloads) = owner::inspect(root)?;
        let seal = owner::verify(root, object, profile, token, downloads)?;
        let internal = if downloads {
            let directory = owner::internal(root, token)?;
            let id = identity(&directory)?;
            Some((directory, id))
        } else {
            None
        };
        Ok(Arc::new(Self {
            payload_bytes: lineage.payload_bytes(),
            root: object,
            internal,
            sealed: identity(&seal)?,
            lineage,
            profile,
            _seal: seal,
            token,
        }))
    }

    pub(super) fn token(&self) -> FileIdentity {
        self.token
    }

    #[cfg(windows)]
    pub(super) fn check_target(&self, target: &Target) -> Result<()> {
        if self.internal.is_some() {
            self.lineage
                .check_lease(&format!(".ito/.ito-lease-{:032x}", 0))?;
            self.lineage.check_target(&format!(".ito/{}", target.path))
        } else {
            self.lineage.check_target(&target.path)
        }
    }

    #[cfg(windows)]
    pub(super) fn check_lease(&self, name: &str) -> Result<()> {
        if self.internal.is_some() {
            self.lineage.check_lease(&format!(".ito/{name}"))
        } else {
            self.lineage.check_lease(name)
        }
    }

    pub(super) fn downloads(&self) -> Result<&File> {
        self.internal.as_ref().ok_or(StoreFailure::InvalidPlan)?;
        self.verified_output()
    }

    pub(super) fn payload_units(&self) -> usize {
        self.lineage.payload_units()
    }

    pub(super) fn verified_root(&self) -> Result<&File> {
        let output = self.verified_output()?;
        if let Some((pinned, id)) = &self.internal {
            check_identity(&owner::internal(output, self.token)?, *id)?;
            return Ok(pinned);
        }
        Ok(output)
    }

    pub(super) fn verified_output(&self) -> Result<&File> {
        let root = os::verified_root(&self.lineage)?;
        check_private(root, self.root.device())?;
        let seal = owner::verify(
            root,
            self.root,
            self.profile,
            self.token,
            self.internal.is_some(),
        )?;
        check_identity(&seal, self.sealed)?;
        Ok(root)
    }
}

impl FileRoot for Root {
    type WriteHandle = WriteHandle;
    type Reader = Reader;
    type Drain = Drain;

    fn profile(&self) -> ProfileId {
        self.anchor.profile
    }

    fn identity(&self) -> Result<FileIdentity> {
        self.anchor.verified_root()?;
        Ok(self.anchor.token())
    }

    fn check_targets(&self, targets: &[Target]) -> Result<()> {
        manifest::checked_keys(&self.anchor, targets).map(drop)
    }

    fn prepare(&self, targets: &[Target]) -> Result<Manifest> {
        manifest::prepare(&self.anchor, targets)
    }

    fn write_handle(&self, manifest: &Manifest) -> Result<WriteHandle> {
        WriteHandle::open(Arc::clone(&self.anchor), manifest)
    }

    fn reader(&self, manifest: &Manifest, index: usize) -> Result<Reader> {
        Reader::open(Arc::clone(&self.anchor), manifest, index)
    }

    fn drain(&self, manifest: &Manifest) -> Result<Drain> {
        Drain::open(Arc::clone(&self.anchor), manifest)
    }
}

impl PayloadRoot for Root {
    type PayloadGuard = PayloadGuard;
    type PayloadHandle = PayloadHandle;
    type ReadGroup = ReadGroup;

    fn read_group(&self, base: &Manifest, payloads: &[Payload]) -> Result<ReadGroup> {
        ReadGroup::open(Arc::clone(&self.anchor), base, payloads)
    }

    fn guard_payloads(&self, base: &Manifest) -> Result<PayloadGuard> {
        PayloadGuard::open(Arc::clone(&self.anchor), base)
    }

    fn prepare_payloads(
        &self,
        base: &Manifest,
        missing: &[FileId],
        names: Option<&ito_ports::files::PayloadNames>,
    ) -> Result<Vec<Payload>> {
        Container::prepare_payloads(Arc::clone(&self.anchor), base, missing, names)
    }

    fn locate(&self, base: &Manifest, payloads: &[Payload]) -> Result<Vec<Option<String>>> {
        if payloads.len() > ito_ports::files::MAX_SLOTS {
            return Err(StoreFailure::OutOfRange);
        }
        Container::locations(Arc::clone(&self.anchor), base, payloads)
    }

    fn pin_payloads(&self, base: &Manifest, payloads: &[Payload]) -> Result<PayloadHandle> {
        PayloadHandle::open(Arc::clone(&self.anchor), base, payloads)
    }
}
