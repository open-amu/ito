//! A damaged or newer destination is evidence to preserve. Only the
//! replacement must pass the current schema's full activation checks.

mod damage;

use super::*;
use crate::{SqliteStore, open::tests::profile::Time};
use std::{fs, path::Path};

fn backup_at(path: &Path) -> Result<()> {
    backup(
        &writer(path, create_mode())?,
        &path.with_file_name("copy.db"),
    )
}

#[test]
fn a_damaged_main_without_journals_uses_the_clock_and_survives_an_interrupted_archive() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    fs::write(&path, b"damaged")?;
    let restored = SqliteStore::restore(&path, &copy, None, Time(1_767_225_600 + 100 * 60))?;
    assert_eq!(restored.history().epoch, epoch(101));
    restored.close()?;
    let retained = path.with_extension("db.before-101");
    assert_eq!(fs::read(&retained)?, b"damaged");
    // Publication succeeded but the final rename had not completed.
    fs::rename(&retained, path.with_extension("db.ito-old"))?;
    let next = SqliteStore::restore(&path, &copy, None, Time(1))?;
    assert_eq!(next.history().epoch, epoch(102));
    assert_eq!(fs::read(retained)?, b"damaged");
    next.close()
}

#[test]
fn a_readable_foreign_owner_vetoes_restore_even_when_the_epoch_column_is_missing() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&dir.path().join("source.db"))?;
    Connection::open(&path)?.execute_batch(
        "CREATE TABLE store_meta(profile_id INTEGER NOT NULL) STRICT;
         INSERT INTO store_meta VALUES (9); PRAGMA user_version=999;",
    )?;
    let bytes = fs::read(&path)?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::WrongProfile)
    ));
    assert_eq!(fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn an_unreadable_database_and_all_its_journals_survive_restore_byte_for_byte() -> Result<()> {
    for pending in [false, true] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        let copy = dir.path().join("copy.db");
        backup_at(&path)?;
        let saved = fs::read(&copy)?;
        for extension in ["db", "db-wal", "db-shm", "db-journal"] {
            fs::write(path.with_extension(extension), extension)?;
        }
        if pending {
            fs::rename(&path, path.with_extension("db.ito-old"))?;
        }
        let restored = SqliteStore::restore(&path, &copy, Some(profile(7)), Time(1))?;
        assert_eq!(restored.history().epoch, epoch(12));
        restored.close()?;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let archived = path.with_extension(format!("db.before-12{suffix}"));
            assert_eq!(fs::read(archived)?, format!("db{suffix}").as_bytes());
        }
        assert_eq!(fs::read(&copy)?, saved);
        let reopened = SqliteStore::open(&path, Some(profile(7)), Time(1))?;
        assert_eq!(reopened.history(), restored.history());
        reopened.close()?;
    }
    Ok(())
}

#[test]
fn a_newer_schema_still_identifies_the_profile_and_raises_the_epoch_floor() -> Result<()> {
    for owner in [7, 9] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        let copy = dir.path().join("copy.db");
        backup_at(&path)?;
        let db = Connection::open(&path)?;
        db.execute(
            "UPDATE store_meta SET profile_id=?1,store_epoch=40",
            [owner],
        )?;
        db.pragma_update(None, "user_version", 999)?;
        drop(db);
        let bytes = fs::read(&path)?;
        let result = SqliteStore::restore(&path, &copy, None, Time(1));
        if owner != 7 {
            assert!(matches!(result, Err(StoreError::WrongProfile)));
            assert_eq!(fs::read(&path)?, bytes);
        } else {
            let restored = result?;
            assert_eq!(restored.history().epoch, epoch(41));
            restored.close()?;
            assert_eq!(fs::read(path.with_extension("db.before-41"))?, bytes);
        }
    }
    Ok(())
}

#[test]
fn an_invalid_backup_never_moves_a_corrupt_destination() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    fs::write(&path, b"damaged")?;
    fs::write(path.with_extension("db-wal"), b"journal")?;
    Connection::open(&copy)?.execute("DROP TABLE writer_build", [])?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::UnsupportedFormat)
    ));
    assert_eq!(fs::read(&path)?, b"damaged");
    assert_eq!(fs::read(path.with_extension("db-wal"))?, b"journal");
    assert!(!path.with_extension("db.ito-old").try_exists()?);
    Ok(())
}

#[test]
fn a_linked_journal_rejects_restore_before_moving_the_main_file() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    fs::write(&path, b"damaged")?;
    let alias = dir.path().join("unrelated");
    fs::write(&alias, b"untouched")?;
    fs::hard_link(&alias, path.with_extension("db-shm"))?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::Configuration)
    ));
    assert_eq!(fs::read(&path)?, b"damaged");
    assert_eq!(fs::read(alias)?, b"untouched");
    Ok(())
}
