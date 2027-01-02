//! Every participant locks the same object outside the user-visible tree.
//! Never recreate it on lookup. Deleting a payload cannot conceal an open
//! descriptor, and draining never requires opening an untrusted replacement.

#[cfg(all(test, unix))]
pub(crate) mod children;
mod replacement;

use std::{fs::File, sync::Arc};

use ito_ports::{files::Manifest, store::StoreFailure};

use crate::{
    Result,
    manifest::validate,
    object::Object,
    os::{
        self, GROUP_FORMAT, LeaseMode, OpenMode, append_inode, check_identity, create_file,
        identity, lock_lease, lock_writer, open_file, sync_directory, sync_file,
    },
    root::Anchor,
    stamp::Stamp,
};

fn name(token: &str) -> String {
    format!(".ito-lease-{token}")
}

// While acquiring a lease, the registered root can disappear behind
// another directory. This cannot establish a member refusal. Keep
// manifest, lock identity and already held handle checks strict.
fn lease_root(anchor: &Anchor) -> Result<&File> {
    match anchor.verified_root() {
        Err(StoreFailure::Unauthorized) => Err(StoreFailure::Unavailable),
        result => result,
    }
}

// Paths cannot contain line breaks. Compare the entire ordered record,
// including roles and spelling, without parsing externally supplied bytes.
fn record(file: &File, manifest: &Manifest) -> Result<Vec<u8>> {
    let mut bytes = GROUP_FORMAT.to_vec();
    append_inode(&mut bytes, identity(file)?)?;
    bytes.extend(manifest.root.get().to_be_bytes());
    let token = manifest.name();
    let total = manifest.artifacts.len();
    for (index, artifact) in manifest.artifacts.iter().enumerate() {
        bytes.extend(Stamp::artifact(&token, total, index, artifact).bytes());
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn check_record(lock: &mut File, manifest: &Manifest) -> Result<()> {
    let expected = record(lock, manifest)?;
    let mut actual = vec![0; expected.len()];
    os::read_record(lock, &mut actual)?;
    if actual != expected || u64::try_from(expected.len()) != Ok(os::record_length(lock)?) {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(())
}

pub(super) fn create(root: &File, manifest: &Manifest) -> Result<()> {
    let mut file = create_file(root, &name(&manifest.name()))?;
    let bytes = record(&file, manifest)?;
    os::write_record(&mut file, &bytes)?;
    sync_file(&file)?;
    sync_directory(root)
}

pub(super) struct Guard {
    lock: File,
    object: Object,
    name: String,
    anchor: Arc<Anchor>,
    #[cfg(all(test, unix))]
    _pins: children::Pins,
}

impl Guard {
    pub(super) fn share(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        Self::acquire(anchor, manifest, LeaseMode::Shared)
    }

    fn acquire(anchor: Arc<Anchor>, manifest: &Manifest, mode: LeaseMode) -> Result<Self> {
        validate(manifest)?;
        if anchor.token() != manifest.root {
            return Err(StoreFailure::Unauthorized);
        }
        let name = name(&manifest.name());
        #[cfg(windows)]
        anchor.check_lease(&name)?;
        #[cfg(all(test, unix))]
        let pins = children::Pins::enter();
        let mut lock = open_file(lease_root(&anchor)?, &name, OpenMode::Read)?;
        lock_lease(&lock, mode)?;
        check_record(&mut lock, manifest)?;
        let guard = Self {
            object: identity(&lock)?,
            lock,
            name,
            anchor,
            #[cfg(all(test, unix))]
            _pins: pins,
        };
        guard.check_lock(lease_root(&guard.anchor)?)?;
        Ok(guard)
    }

    pub(super) fn lock_writer(&self, directory: &File, mode: LeaseMode) -> Result<()> {
        lock_writer(directory, &self.lock, mode)
    }

    // A relocated root can make a target too long to open. Draining
    // still needs only the shorter lease, never a member lookup.
    #[cfg(windows)]
    pub(super) fn check_paths(&self, manifest: &Manifest) -> Result<()> {
        for artifact in &manifest.artifacts {
            self.anchor.check_target(&artifact.target)?;
        }
        Ok(())
    }

    pub(super) fn anchor(&self) -> &Arc<Anchor> {
        &self.anchor
    }

    pub(super) fn check(&self) -> Result<&File> {
        let root = self.anchor.verified_root()?;
        self.check_lock(root)?;
        Ok(root)
    }

    fn check_lock(&self, root: &File) -> Result<File> {
        let current = open_file(root, &self.name, OpenMode::Read)?;
        check_identity(&current, self.object)?;
        Ok(current)
    }
}

/// One shared group lock owned by the host from the admission recheck
/// through the commit of a selection. Closing or dropping it allows drain
/// once the last handle has also closed. It grants no write permission.
///
/// ```
/// use ito_fs::PayloadGuard;
/// fn cancel(guard: PayloadGuard) { guard.close(); }
/// ```
///
/// ```compile_fail
/// use ito_fs::PayloadGuard;
/// fn cancel(guard: PayloadGuard) { guard.close(); }
/// fn forge(guard: PayloadGuard) { cancel(PayloadGuard { ..guard }); }
/// ```
#[must_use]
pub struct PayloadGuard {
    _guard: Guard,
}

impl PayloadGuard {
    pub(super) fn open(anchor: Arc<Anchor>, base: &Manifest) -> Result<Self> {
        Ok(Self {
            _guard: Guard::share(anchor, base)?,
        })
    }

    /// Relinquish the reservation without modifying any file.
    pub fn close(self) {}
}

/// One exclusive group lock through claim release. The store must also
/// verify the stop evidence and the entire manifest in the transaction.
/// Closing or dropping the proof cancels exclusion without touching data.
#[must_use]
pub struct Drain {
    guard: Guard,
}

impl Drain {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        Ok(Self {
            guard: Guard::acquire(anchor, manifest, LeaseMode::Exclusive)?,
        })
    }

    // A live drain from another registration, or the right container with
    // different membership, cannot confer custody for irreversible work.
    pub(super) fn check(&self, anchor: &Anchor, base: &Manifest) -> Result<()> {
        validate(base)?;
        if !std::ptr::eq(self.guard.anchor().as_ref(), anchor) || anchor.token() != base.root {
            return Err(StoreFailure::Unauthorized);
        }
        let root = lease_root(anchor)?;
        check_record(&mut self.guard.check_lock(root)?, base)
    }

    /// Release the drain lock without deleting any file.
    pub fn close(self) {}
}
