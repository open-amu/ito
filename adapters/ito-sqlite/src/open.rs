//! Open an existing store, create one explicitly, or activate an isolated backup.

mod activate_backup;
mod backup;
mod file;
mod profile;
mod restore;
mod schema;

use std::path::Path;

use ito_ports::store::{ProfileId, StoreEpoch};
use rusqlite::{Connection, TransactionBehavior};

use crate::{Result, StoreError};

pub(crate) use backup::backup;
use file::local_path;
#[cfg(not(windows))]
pub(crate) use file::lock_options;
#[cfg(windows)]
pub(crate) use file::windows::{Directory, profile_lock, read_file, sidecar_lock};
pub use profile::ProfileIdentity;
pub(crate) use profile::Startup;
pub use restore::RestoreInventory;
#[cfg(test)]
pub(crate) use schema::activate;

/// How the host acquired the database. Normal startup must never recreate a missing file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenMode {
    /// Reserve a new file exclusively. Fails even if an existing file is empty.
    Create {
        /// Owner of the new database.
        profile: ProfileId,
        /// Fresh host-allocated epoch in 1..=i32::MAX.
        epoch: StoreEpoch,
    },
    /// Require an existing, active database with this exact identity.
    Existing {
        /// Expected owner.
        profile: ProfileId,
        /// Expected current epoch.
        epoch: StoreEpoch,
    },
    /// Activate a separate backup in place. Preserve historical receipts and
    /// windows, but require fresh host authorization for every principal.
    /// The host must track epochs outside the backup. Pick a value greater
    /// than every epoch ever issued for this profile, including lost histories.
    /// Inherited tasks retain all facts but cannot dispatch another create.
    Restore {
        /// Expected owner of the backup.
        profile: ProfileId,
        /// Epoch in the backup.
        previous: StoreEpoch,
        /// Fresh host-allocated epoch in 1..=i32::MAX.
        epoch: StoreEpoch,
    },
}

pub(crate) fn writer(path: &Path, mode: OpenMode) -> Result<Connection> {
    file::check_build()?;
    let path = local_path(path)?;
    let schema_version = match mode {
        OpenMode::Create { profile, epoch } => {
            // Reject unrepresentable IDs before reserving the file.
            i64::try_from(profile.get())?;
            i32::try_from(epoch.get())?;
            // Replacement may have moved the previous file without yet
            // publishing the new one. A fresh profile must not take its place.
            restore::check_pending(&path)?;
            file::reserve(&path)?;
            0
        }
        OpenMode::Existing { .. } | OpenMode::Restore { .. } => {
            // Changing journal mode writes to the database header, even before BEGIN.
            let source = file::read_only(&path)?;
            let schema_version = schema::preflight(&source, mode)?;
            schema::check_objects(&source, schema_version)?;
            file::check_integrity(&source)?;
            if schema_version < schema::CURRENT {
                backup::before_upgrade(&source, &path, schema_version)?;
            }
            schema_version
        }
    };

    let mut db = file::write_connection(&path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema::activate(&tx, mode, schema_version)?;
    tx.commit().map_err(StoreError::Commit)?;
    Ok(db)
}

pub(crate) fn reader(path: &Path) -> Result<Connection> {
    let db = file::read_only(&local_path(path)?)?;
    if schema::read_version(&db, false)? != schema::CURRENT {
        return Err(StoreError::UnsupportedFormat);
    }
    Ok(db)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::interruption::{TARGET, interrupt_test, wait_for_kill};
