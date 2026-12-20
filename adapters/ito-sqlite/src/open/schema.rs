//! Validate a durable format before opening it and publish upgrades atomically.

mod catalog;
mod hooks;

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{OpenMode, activate_backup};
use crate::{Result, StoreError};

pub(super) use catalog::CURRENT;
#[cfg(test)]
pub(super) use catalog::registered;

const ACTIVE: i32 = i32::from_be_bytes(*b"ITO1");
pub(super) const BACKUP: i32 = i32::from_be_bytes(*b"ITOB");

pub(super) fn version(db: &Connection, restore: bool) -> Result<i32> {
    let id: i32 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !matches!(id, ACTIVE | BACKUP) || !(1..=CURRENT).contains(&version) {
        return Err(StoreError::UnsupportedFormat);
    }
    if (id == BACKUP) != restore {
        return Err(StoreError::WrongEpoch);
    }
    Ok(version)
}

pub(super) fn inspect(db: &Connection, mode: OpenMode) -> Result<i32> {
    let (profile, expected) = match mode {
        OpenMode::Create { .. } => return Err(StoreError::AlreadyExists),
        OpenMode::Existing { profile, epoch } => (profile, epoch),
        OpenMode::Restore {
            profile,
            previous,
            epoch,
        } => {
            i32::try_from(epoch.get())?;
            if epoch.get() <= previous.get() {
                return Err(StoreError::WrongEpoch);
            }
            (profile, previous)
        }
    };
    let version = version(db, matches!(mode, OpenMode::Restore { .. }))?;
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
    Ok(version)
}

// A version number alone cannot establish that a required index, CHECK or
// trigger is still present. Compare the persisted objects to the frozen DDL,
// ignoring additional objects and differences in checkout line endings.
pub(super) fn check_objects(db: &Connection, version: i32) -> Result<()> {
    let reference = catalog::reference(version)?;
    let mut expected = reference.prepare(
        "SELECT type, name, sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'",
    )?;
    let mut rows = expected.query([])?;
    let mut current = db.prepare("SELECT sql FROM sqlite_schema WHERE type = ?1 AND name = ?2")?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let name: String = row.get(1)?;
        let definition: String = row.get(2)?;
        let actual: String = current
            .query_row([kind, name], |r| r.get(0))
            .optional()?
            .ok_or(StoreError::UnsupportedFormat)?;
        if actual.replace("\r\n", "\n") != definition.replace("\r\n", "\n") {
            return Err(StoreError::UnsupportedFormat);
        }
    }
    catalog::validate(db, version)
}

pub(crate) fn activate(db: &Transaction<'_>, mode: OpenMode, version: i32) -> Result<()> {
    // A different opener may have upgraded the file since the read-only preflight.
    let actual = match mode {
        OpenMode::Create { .. } => 0,
        _ => inspect(db, mode)?,
    };
    if actual != version {
        return Err(StoreError::UnsupportedFormat);
    }
    catalog::upgrade(db, mode, version)?;
    if let OpenMode::Restore {
        previous, epoch, ..
    } = mode
    {
        activate_backup::begin_epoch(db, previous, epoch)?;
    }
    if !matches!(mode, OpenMode::Existing { .. }) {
        db.pragma_update(None, "application_id", ACTIVE)?;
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
