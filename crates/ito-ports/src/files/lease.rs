//! A proof owns the live native guard and its exact input together. Neither
//! an old observation nor a different manifest can substitute for this pin.

use super::{FileRoot, Manifest};
use crate::store::{ProfileId, StoreFailure};
use alloc::sync::Arc;

mod replacement;
pub use replacement::{ReplaceMissing, ReplacementFiles, ReplacementLease, ReplacementStore};

/// One entire writer group. The caller holds it across the dispatch commit
/// and transfers ownership to the driver. Dropping it cancels an unused pin.
///
/// Once pinned the caller cannot replace the manifest under the guard.
///
/// ```
/// use ito_ports::files::{FileRoot, WriteLease, Manifest};
/// fn inspect<F: FileRoot>(lease: &mut WriteLease<F>, other: Manifest) {
///     let _ = lease.verified();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::{FileRoot, WriteLease, Manifest};
/// fn inspect<F: FileRoot>(lease: &mut WriteLease<F>, other: Manifest) {
///     let _ = lease.verified();
///     lease.manifest = other;
/// }
/// ```
#[must_use]
pub struct WriteLease<F: FileRoot> {
    manifest: Manifest,
    handle: F::WriteHandle,
    profile: ProfileId,
}

impl<F: FileRoot> WriteLease<F> {
    /// Pin without writing. The store must still authorize the call.
    pub fn acquire(root: &F, manifest: Manifest) -> Result<Self, StoreFailure> {
        let handle = root.write_handle(&manifest)?;
        Ok(Self {
            manifest,
            handle,
            profile: root.profile(),
        })
    }

    /// The immutable inputs the adapter verified under this grant.
    pub fn verified(&self) -> (ProfileId, &Manifest) {
        (self.profile, &self.manifest)
    }

    /// Transfer the live group after commit.
    pub fn into_handle(self) -> (Manifest, F::WriteHandle) {
        (self.manifest, self.handle)
    }
}

/// Exclusive, non-cloneable proof. The caller keeps it through the release
/// transaction. Dropping the proof unlocks the group.
///
/// Once pinned the caller cannot replace the manifest under the guard.
///
/// ```
/// use ito_ports::files::{FileRoot, DrainLease, Manifest};
/// fn inspect<F: FileRoot>(lease: &mut DrainLease<F>, other: Manifest) {
///     let _ = lease.verified();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::{FileRoot, DrainLease, Manifest};
/// fn inspect<F: FileRoot>(lease: &mut DrainLease<F>, other: Manifest) {
///     let _ = lease.verified();
///     lease.manifest = other;
/// }
/// ```
#[must_use]
pub struct DrainLease<F: FileRoot> {
    manifest: Arc<Manifest>,
    _drain: F::Drain,
    profile: ProfileId,
}

impl<F: FileRoot> DrainLease<F> {
    /// An open write or read handle must cause this operation to fail.
    pub fn acquire(root: &F, manifest: Manifest) -> Result<Self, StoreFailure> {
        let drain = root.drain(&manifest)?;
        Ok(Self {
            manifest: Arc::new(manifest),
            _drain: drain,
            profile: root.profile(),
        })
    }

    /// The immutable inputs verified while the group is exclusive.
    pub fn verified(&self) -> (ProfileId, &Arc<Manifest>) {
        (self.profile, &self.manifest)
    }

    /// Borrow the physical guard for a checked operation without allowing
    /// the manifest or owner to change until the guard is returned.
    pub fn guard(&self) -> &F::Drain {
        &self._drain
    }
}
