//! Host registration is exclusive. Child leases keep the root and its
//! ancestors pinned without delaying a same-profile host restart.

mod owner;

use std::{fs::File, path::Path, sync::Arc};

use ito_ports::{
    files::{FileId, FileIdentity, FileRoot, Manifest, Payload, PayloadRoot, Target},
    store::ProfileId,
};

use crate::{
    Drain, PayloadGuard, PayloadHandle, Reader, Result, WriteHandle,
    container::Container,
    manifest,
    object::Object,
    os::{self, Lineage, check_identity, check_private, identity},
    stamp,
};

/// The host owns one private directory and at most 128 ancestors. Close
/// or drop releases the host lock. Child leases keep their own pins.
#[must_use]
pub struct Root {
    anchor: Arc<Anchor>,
    _registration: File,
}

impl Root {
    /// Register an existing absolute directory. First registration requires an
    /// empty, locally owned directory without group or other write permissions.
    /// Requires local advisory locks, extended attributes and a stable
    /// filesystem UUID. On Linux choose XFS, ext4 or Btrfs with the required
    /// descriptor queries. Unsupported roots return Unavailable. Retry Busy
    /// after the other host closes. Leave unexpected or partial seals intact
    /// for inspection. Closing preserves the original profile's ownership.
    pub fn register(path: &Path, profile: ProfileId) -> Result<Self> {
        let lineage = os::open_lineage(path, owner::MARKER)?;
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
        manifest::preflight(targets).map(drop)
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
