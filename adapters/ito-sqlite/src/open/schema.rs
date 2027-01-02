//! Validate a durable format before opening it and publish upgrades atomically.

mod catalog;
mod definitions;
mod hooks;

use rusqlite::{Connection, Transaction};

use super::{OpenMode, activate_backup};
use crate::{Result, StoreError};

pub(super) use catalog::CURRENT;
#[cfg(test)]
pub(super) use catalog::registered;

pub(super) const ACTIVE: i32 = i32::from_be_bytes(*b"ITO1");
pub(super) const BACKUP: i32 = i32::from_be_bytes(*b"ITOB");

pub(super) fn read_version(db: &Connection, restore: bool) -> Result<i32> {
    let application_id: i32 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let schema_version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !matches!(application_id, ACTIVE | BACKUP) || !(1..=CURRENT).contains(&schema_version) {
        return Err(StoreError::UnsupportedFormat);
    }
    if (application_id == BACKUP) != restore {
        return Err(StoreError::WrongEpoch);
    }
    Ok(schema_version)
}

pub(super) fn preflight(db: &Connection, mode: OpenMode) -> Result<i32> {
    let (profile, expected, backup) = match mode {
        OpenMode::Create { .. } => return Err(StoreError::AlreadyExists),
        OpenMode::Existing { profile, epoch } => (profile, epoch, false),
        OpenMode::Restore {
            profile,
            previous,
            epoch,
        } => {
            i32::try_from(epoch.get())?;
            if epoch.get() <= previous.get() {
                return Err(StoreError::WrongEpoch);
            }
            (profile, previous, true)
        }
    };
    let schema_version = read_version(db, backup)?;
    let identity = db.query_row(
        "SELECT profile_id, store_epoch FROM store_meta WHERE singleton = 1",
        [],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    if identity.0 != i64::try_from(profile.get())? {
        return Err(StoreError::WrongProfile);
    }
    if identity.1 != i64::try_from(expected.get())? {
        return Err(StoreError::WrongEpoch);
    }
    Ok(schema_version)
}

pub(super) fn check_objects(db: &Connection, schema_version: i32) -> Result<()> {
    definitions::check(db, schema_version, |_, _| true)?;
    catalog::validate(db, schema_version)
}

// A veto only needs the tables read by check_claimed_roots. An unrelated
// missing trigger or application marker must not hide a later claim.
// This check can never authorize activation or a restore inventory.
pub(super) fn check_claim_tables(db: &Connection) -> Result<()> {
    let version: i32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if !(1..=CURRENT).contains(&version) {
        return Err(StoreError::UnsupportedFormat);
    }
    definitions::check(db, version, |kind, name| {
        kind == "table" && matches!(name, "claims" | "executions" | "tasks" | "file_manifests")
    })
}

pub(crate) fn activate(db: &Transaction<'_>, mode: OpenMode, schema_version: i32) -> Result<()> {
    // A different opener may have upgraded the file since the read-only preflight.
    let actual = match mode {
        OpenMode::Create { .. } => 0,
        OpenMode::Existing { .. } | OpenMode::Restore { .. } => preflight(db, mode)?,
    };
    if actual != schema_version {
        return Err(StoreError::UnsupportedFormat);
    }
    catalog::upgrade(db, mode, schema_version)?;
    match mode {
        OpenMode::Existing { .. } => {}
        OpenMode::Create { .. } => db.pragma_update(None, "application_id", ACTIVE)?,
        OpenMode::Restore {
            previous, epoch, ..
        } => {
            activate_backup::begin_epoch(db, previous, epoch)?;
            db.pragma_update(None, "application_id", ACTIVE)?;
        }
    }
    record_build(db)
}

fn record_build(db: &Transaction<'_>) -> Result<()> {
    db.execute_batch(
        "INSERT INTO writer_build(singleton, sqlite_version, source_id, compile_options)
         VALUES (1, sqlite_version(), sqlite_source_id(),
                 (SELECT group_concat(compile_options, char(10) ORDER BY compile_options)
                  FROM pragma_compile_options))
         ON CONFLICT(singleton) DO UPDATE SET
             sqlite_version = excluded.sqlite_version,
             source_id = excluded.source_id,
             compile_options = excluded.compile_options
         WHERE writer_build.source_id != excluded.source_id
            OR writer_build.sqlite_version != excluded.sqlite_version
            OR writer_build.compile_options != excluded.compile_options;",
    )?;
    Ok(())
}
