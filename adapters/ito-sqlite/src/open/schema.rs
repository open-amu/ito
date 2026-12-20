//! Migration inputs are append-only. The v1 fixture uses the same frozen DDL.

use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{OpenMode, recovery};
use crate::{Result, StoreError};

const ACTIVE: i32 = i32::from_be_bytes(*b"ITO1");
pub(super) const BACKUP: i32 = i32::from_be_bytes(*b"ITOB");
pub(super) const CURRENT: i32 = 5;

const INITIAL: [&str; 3] = [
    include_str!("../../migrations/001_meta.sql"),
    include_str!("../../migrations/002_projection.sql"),
    include_str!("../../migrations/003_acceptance.sql"),
];
const HISTORY: &str = include_str!("../../migrations/004_store_history.sql");

const RECOVERY: [&str; 5] = [
    include_str!("../../migrations/005_dispatch_revision.sql"),
    include_str!("../../migrations/006_recovery.sql"),
    include_str!("../../migrations/007_identities.sql"),
    include_str!("../../migrations/008_event_freeze.sql"),
    include_str!("../../migrations/009_inventory.sql"),
];
const RESERVATION_LIMITS: &str = include_str!("../../migrations/010_reservation_limits.sql");
const DELIVERY: [&str; 3] = [
    include_str!("../../migrations/011_controls.sql"),
    include_str!("../../migrations/012_recovery.sql"),
    include_str!("../../migrations/013_lifecycle.sql"),
];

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
    let reference = Connection::open_in_memory()?;
    for sql in INITIAL {
        reference.execute_batch(sql)?;
    }
    if version >= 2 {
        reference.execute_batch(HISTORY)?;
    }
    if version >= 3 {
        for sql in RECOVERY {
            reference.execute_batch(sql)?;
        }
    }
    if version >= 4 {
        reference.execute_batch(RESERVATION_LIMITS)?;
    }
    if version >= 5 {
        for sql in DELIVERY {
            reference.execute_batch(sql)?;
        }
    }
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
    if version >= 2 {
        let latest: bool = db.query_row(
            "SELECT store_epoch IS (SELECT max(store_epoch) FROM store_epochs)
             FROM store_meta WHERE singleton = 1",
            [],
            |r| r.get(0),
        )?;
        if !latest {
            return Err(StoreError::Corrupt);
        }
    }
    if version >= 3 {
        recovery::verify_allocator(db)?;
    } else if version == 2 {
        recovery::verify_legacy(db)?;
    }
    Ok(())
}

pub(crate) fn activate(db: &Transaction<'_>, mode: OpenMode, version: i32) -> Result<()> {
    if let OpenMode::Create { profile, epoch } = mode {
        for sql in INITIAL {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO store_meta(singleton, profile_id, store_epoch) VALUES (1, ?1, ?2)",
            [i64::try_from(profile.get())?, i64::try_from(epoch.get())?],
        )?;
    } else if inspect(db, mode)? != version {
        // A different opener may have upgraded the file since the read-only preflight.
        return Err(StoreError::UnsupportedFormat);
    }

    if version < 2 {
        db.execute_batch(HISTORY)?;
        db.execute(
            "INSERT INTO store_epochs(store_epoch, reason) SELECT store_epoch, ?1 FROM store_meta",
            [if version == 0 { "created" } else { "upgraded" }],
        )?;
    }
    if version < 3 {
        recovery::verify_legacy(db)?;
        for sql in RECOVERY {
            db.execute_batch(sql)?;
        }
    }
    if version < 4 {
        db.execute_batch(RESERVATION_LIMITS)?;
    }
    if version < 5 {
        for sql in DELIVERY {
            db.execute_batch(sql)?;
        }
    }
    if version < CURRENT {
        db.pragma_update(None, "user_version", CURRENT)?;
    }
    if let OpenMode::Restore {
        previous, epoch, ..
    } = mode
    {
        recovery::activate(db, previous, epoch)?;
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
