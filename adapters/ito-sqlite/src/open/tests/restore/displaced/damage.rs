//! Inspecting a displaced file must distinguish broken metadata from an
//! exhausted history, a different application or a foreign profile.

use super::*;

#[test]
fn an_unknown_sqlite_schema_format_preserves_the_unreadable_main_file() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    let mut bytes = fs::read(&path)?;
    bytes[44..48].copy_from_slice(&5_u32.to_be_bytes());
    fs::write(&path, &bytes)?;
    assert!(SqliteStore::open(&path, None, Time(1)).is_err());
    let restored = SqliteStore::restore(&path, &copy, None, Time(1))?;
    assert_eq!(restored.history().epoch, epoch(12));
    restored.close()?;
    assert_eq!(fs::read(path.with_extension("db.before-12"))?, bytes);
    Ok(())
}

#[test]
fn a_damaged_maximum_epoch_keeps_the_last_recorded_history_as_a_floor() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    SqliteStore::restore(&path, &copy, None, Time(1_767_225_600 + 40 * 60))?.close()?;
    Connection::open(&path)?.execute("UPDATE store_meta SET store_epoch=?1", [i32::MAX])?;
    assert!(matches!(
        SqliteStore::open(&path, None, Time(1)),
        Err(StoreError::Corrupt)
    ));
    let bytes = fs::read(&path)?;
    let restored = SqliteStore::restore(&path, &copy, None, Time(1))?;
    assert_eq!(restored.history().epoch, epoch(42));
    restored.close()?;
    assert_eq!(fs::read(path.with_extension("db.before-42"))?, bytes);
    Ok(())
}

#[test]
fn a_confirmed_maximum_epoch_cannot_reuse_an_older_range() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&dir.path().join("source.db"))?;
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(i32::MAX as u64),
    };
    drop(writer(&path, mode)?);
    let bytes = fs::read(&path)?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::OutOfRange)
    ));
    assert_eq!(fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn a_broken_allocator_page_cannot_erase_a_confirmed_maximum_epoch() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&dir.path().join("source.db"))?;
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(i32::MAX as u64),
    };
    let db = writer(&path, mode)?;
    let offset: usize = db.query_row(
        "SELECT (rootpage-1)*page_size FROM sqlite_schema, pragma_page_size
         WHERE name='identity_sequence'",
        [],
        |row| row.get(0),
    )?;
    drop(db);
    let mut bytes = fs::read(&path)?;
    bytes[offset] = 0;
    fs::write(&path, &bytes)?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::OutOfRange)
    ));
    assert_eq!(fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn an_unknown_wal_version_preserves_the_log_and_still_checks_the_main_owner() -> Result<()> {
    // A checksummed big-endian header for WAL format 3007001 and one
    // trailing byte. SQLite ignores invalid checksums and header-only logs.
    let wal = [
        0x377f0683_u32,
        3007001,
        4096,
        0,
        0,
        0,
        0x1604e6da,
        0xbcddce95,
        0,
    ]
    .map(u32::to_be_bytes);
    for owner in [7, 9] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        let copy = dir.path().join("copy.db");
        backup_at(&dir.path().join("source.db"))?;
        drop(writer(
            &path,
            OpenMode::Create {
                profile: profile(owner),
                epoch: epoch(33),
            },
        )?);
        let bytes = fs::read(&path)?;
        let journal = path.with_extension("db-wal");
        fs::write(&journal, &wal.as_flattened()[..33])?;
        let result = SqliteStore::restore(&path, &copy, None, Time(1));
        if owner == 9 {
            assert!(matches!(result, Err(StoreError::WrongProfile)));
            assert_eq!(fs::read(&path)?, bytes);
            assert_eq!(fs::read(journal)?, wal.as_flattened()[..33]);
        } else {
            let restored = result?;
            assert_eq!(restored.history().epoch, epoch(34));
            restored.close()?;
            assert_eq!(fs::read(path.with_extension("db.before-34"))?, bytes);
            assert_eq!(
                fs::read(path.with_extension("db.before-34-wal"))?,
                wal.as_flattened()[..33]
            );
        }
    }
    Ok(())
}

#[test]
fn a_readable_database_from_another_application_is_never_displaced() -> Result<()> {
    for application in [0, 1234] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        let copy = dir.path().join("copy.db");
        backup_at(&dir.path().join("source.db"))?;
        let other = Connection::open(&path)?;
        other.execute("CREATE TABLE unrelated(value TEXT)", [])?;
        other.pragma_update(None, "application_id", application)?;
        drop(other);
        let bytes = fs::read(&path)?;
        assert!(matches!(
            SqliteStore::restore(&path, &copy, None, Time(1)),
            Err(StoreError::UnsupportedFormat)
        ));
        assert_eq!(fs::read(&path)?, bytes);
        assert!(!path.with_extension("db.ito-old").try_exists()?);
    }
    Ok(())
}

#[test]
fn an_empty_file_is_still_restorable_without_an_application_marker() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    fs::write(&path, [])?;
    let restored = SqliteStore::restore(&path, &copy, None, Time(1))?;
    assert_eq!(restored.history().epoch, epoch(12));
    restored.close()?;
    assert!(fs::read(path.with_extension("db.before-12"))?.is_empty());
    Ok(())
}

#[test]
fn a_foreign_pending_database_vetoes_restore_over_an_unreadable_main_file() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup_at(&path)?;
    fs::write(&path, b"damaged")?;
    let pending = path.with_extension("db.ito-old");
    drop(writer(
        &pending,
        OpenMode::Create {
            profile: profile(9),
            epoch: epoch(11),
        },
    )?);
    let bytes = fs::read(&pending)?;
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time(1)),
        Err(StoreError::WrongProfile)
    ));
    assert_eq!(fs::read(&path)?, b"damaged");
    assert_eq!(fs::read(&pending)?, bytes);
    assert!(!path.with_extension("db.ito-old-1").try_exists()?);
    Ok(())
}

#[test]
fn a_matching_profile_still_identifies_a_displaced_store_with_a_broken_header() -> Result<()> {
    for damaged in [68..72, 40..100] {
        for owner in [7, 9] {
            let dir = crate::fixture::tempdir()?;
            let path = dir.path().join("state.db");
            let copy = dir.path().join("copy.db");
            backup_at(&dir.path().join("source.db"))?;
            drop(writer(
                &path,
                OpenMode::Create {
                    profile: profile(owner),
                    epoch: epoch(33),
                },
            )?);
            let mut bytes = fs::read(&path)?;
            bytes[damaged.clone()].fill(0);
            fs::write(&path, &bytes)?;
            assert!(SqliteStore::open(&path, None, Time(1)).is_err());
            let result = SqliteStore::restore(&path, &copy, None, Time(1));
            if owner == 9 {
                assert!(matches!(result, Err(StoreError::WrongProfile)));
                assert_eq!(fs::read(&path)?, bytes);
                assert!(!path.with_extension("db.ito-old").try_exists()?);
            } else {
                let restored = result?;
                assert_eq!(restored.history().epoch, epoch(34));
                restored.close()?;
                assert_eq!(fs::read(path.with_extension("db.before-34"))?, bytes);
            }
        }
    }
    Ok(())
}
