//! Every participant locks the same object outside the user-visible tree.
//! Never recreate it on lookup. Deleting a payload cannot conceal an open
//! descriptor, and draining never requires opening an untrusted replacement.

use std::{
    fs::File,
    io::{Read, Write},
    sync::Arc,
};

use ito_ports::{files::Manifest, store::StoreFailure};

use crate::{
    Result,
    manifest::validate,
    object::Object,
    os::{
        OpenMode, append_inode, check_identity, create_file, identity, lock_error, open_file,
        sync_directory, sync_file,
    },
    root::Anchor,
    stamp::Stamp,
};

fn name(token: &str) -> String {
    format!(".ito-lease-{token}")
}

// Paths cannot contain line breaks. Compare the entire ordered record,
// including roles and spelling, without parsing externally supplied bytes.
fn record(file: &File, manifest: &Manifest) -> Result<Vec<u8>> {
    let mut bytes = b"ito-group-v1".to_vec();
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

pub(super) fn create(root: &File, manifest: &Manifest) -> Result<()> {
    let mut file = create_file(root, &name(&manifest.name()))?;
    file.write_all(&record(&file, manifest)?)
        .map_err(|_| StoreFailure::OutcomeUnknown)?;
    sync_file(&file)?;
    sync_directory(root)
}

pub(super) struct Guard {
    // Held only for its lock. Its identity is read once.
    _lock: File,
    object: Object,
    name: String,
    anchor: Arc<Anchor>,
}

enum Mode {
    Shared,
    Exclusive,
}

impl Guard {
    pub(super) fn share(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        Self::acquire(anchor, manifest, Mode::Shared)
    }

    fn acquire(anchor: Arc<Anchor>, manifest: &Manifest, mode: Mode) -> Result<Self> {
        validate(manifest)?;
        if anchor.token() != manifest.root {
            return Err(StoreFailure::Unauthorized);
        }
        let name = name(&manifest.name());
        let mut lock = open_file(anchor.verified_root()?, &name, OpenMode::Read)?;
        match mode {
            Mode::Shared => lock.try_lock_shared(),
            Mode::Exclusive => lock.try_lock(),
        }
        .map_err(lock_error)?;
        let expected = record(&lock, manifest)?;
        let mut actual = vec![0; expected.len()];
        lock.read_exact(&mut actual)
            .map_err(|_| StoreFailure::Unauthorized)?;
        if actual != expected
            || u64::try_from(expected.len())
                != Ok(lock
                    .metadata()
                    .map_err(|_| StoreFailure::Unavailable)?
                    .len())
        {
            return Err(StoreFailure::Unauthorized);
        }
        let guard = Self {
            object: identity(&lock)?,
            _lock: lock,
            name,
            anchor,
        };
        guard.check()?;
        Ok(guard)
    }

    pub(super) fn check(&self) -> Result<&File> {
        let root = self.anchor.verified_root()?;
        let current = open_file(root, &self.name, OpenMode::Read)?;
        check_identity(&current, self.object)?;
        Ok(root)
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
    _guard: Guard,
}

impl Drain {
    pub(super) fn open(anchor: Arc<Anchor>, manifest: &Manifest) -> Result<Self> {
        Ok(Self {
            _guard: Guard::acquire(anchor, manifest, Mode::Exclusive)?,
        })
    }

    /// Release the drain lock without deleting any file.
    pub fn close(self) {}
}
