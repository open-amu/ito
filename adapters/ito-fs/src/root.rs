//! Host registration is exclusive. Child leases keep the root and its
//! ancestors pinned without delaying a same-profile host restart.

mod owner;
#[cfg(all(test, unix))]
mod tests;

use std::{fs::File, path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, FileIdentity, FileRoot, Manifest, Payload, PayloadRoot, Target},
    store::ProfileId,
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
        Self::register_lineage(lineage, profile)
    }

    /// Create the final component of an absolute Windows path with a protected
    /// DACL and register it. Existing entries are refused without changing ACLs.
    /// Failure can leave a directory or partial seal. Inspect it before retrying
    /// registration. Close the returned root to release the host lock.
    #[cfg(windows)]
    pub fn create_and_register(path: &Path, profile: ProfileId) -> Result<Self> {
        let lineage = os::create_lineage(path, owner::MARKER)?;
        Self::register_lineage(lineage, profile)
    }

    /// Return the Windows directory flag observed at registration. It is
    /// diagnostic only and never relaxes name collision checks.
    #[cfg(windows)]
    pub fn case_sensitive(&self) -> bool {
        self.anchor.lineage.case_sensitive()
    }

    fn register_lineage(lineage: Lineage, profile: ProfileId) -> Result<Self> {
        let registration = os::registration(&lineage)?;
        let root = os::verified_root(&lineage)?;
        check_private(root, identity(root)?.device())?;
        os::check_stamp_support(root)?;
        owner::register(root, profile)?;
        let anchor = Anchor::open(lineage, profile)?;
        Ok(Self {
            anchor,
            _registration: registration,
        })
    }

    /// Release registration. Outstanding child leases retain their own locks.
    pub fn close(self) {}
}

// A pinned descriptor keeps its identity, so the root's and the seal's
// are read once. The seal stays open to keep its inode from being reused.
pub(super) struct Anchor {
    lineage: Lineage,
    profile: ProfileId,
    root: Object,
    _seal: File,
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
        let seal = owner::verify(root, object, profile, token)?;
        Ok(Arc::new(Self {
            root: object,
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
        self.lineage.check_target(&target.path)
    }

    #[cfg(windows)]
    pub(super) fn check_lease(&self, name: &str) -> Result<()> {
        self.lineage.check_lease(name)
    }

    pub(super) fn verified_root(&self) -> Result<&File> {
        let root = os::verified_root(&self.lineage)?;
        check_private(root, self.root.device())?;
        let seal = owner::verify(root, self.root, self.profile, self.token)?;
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

    fn prepare_payloads(&self, base: &Manifest, missing: &[FileId]) -> Result<Vec<Payload>> {
        Container::prepare_payloads(Arc::clone(&self.anchor), base, missing)
    }

    fn pin_payloads(&self, base: &Manifest, payloads: &[Payload]) -> Result<PayloadHandle> {
        PayloadHandle::open(Arc::clone(&self.anchor), base, payloads)
    }
}
