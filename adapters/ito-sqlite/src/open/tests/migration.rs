mod identities;
mod reservations;

use super::{OpenMode, epoch, existing, profile, reader, writer};
use crate::{Result, StoreError};
use rusqlite::Connection;
use std::path::Path;

fn legacy(path: &Path) -> Result<()> {
    let db = Connection::open(path)?;
    for migration in [
        include_str!("../../../migrations/001_meta.sql"),
        include_str!("../../../migrations/002_projection.sql"),
        include_str!("../../../migrations/003_acceptance.sql"),
        include_str!("../../../tests/fixtures/v1.sql"),
    ] {
        db.execute_batch(migration)?;
    }
    Ok(())
}

#[test]
fn identity_and_format_must_match_before_changing_the_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    legacy(&path)?;
    let bytes = std::fs::read(&path)?;
    let wrong_profile = OpenMode::Existing {
        profile: profile(8),
        epoch: epoch(11),
    };
    let wrong_epoch = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, wrong_profile),
        Err(StoreError::WrongProfile)
    ));
    assert!(matches!(
        writer(&path, wrong_epoch),
        Err(StoreError::WrongEpoch)
    ));
    assert_eq!(std::fs::read(&path)?, bytes);
    assert!(!dir.path().join("state.db.before-v1.bak").exists());

    Connection::open(&path)?.pragma_update(None, "user_version", 99)?;
    let bytes = std::fs::read(&path)?;
    assert!(matches!(
        writer(&path, existing()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert!(matches!(reader(&path), Err(StoreError::UnsupportedFormat)));
    assert_eq!(std::fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn upgrade_preserves_v1_data_and_takes_a_consistent_backup_first() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    legacy(&path)?;
    let db = writer(&path, existing())?;
    let copy = Connection::open(dir.path().join("state.db.before-v1.bak"))?;
    for (conn, expected) in [(&copy, 1), (&db, 4)] {
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, expected);
        let window: i64 = conn.query_row(
            "SELECT window_id FROM request_windows WHERE principal_id = 3 AND store_epoch = 11",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(window, 19);
    }
    Ok(())
}

#[test]
fn a_dropped_guard_invalidates_even_a_recognized_version() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    legacy(&path)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_create_attempt")?;
    let bytes = std::fs::read(&path)?;
    assert!(matches!(
        writer(&path, existing()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert_eq!(std::fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn a_failed_migration_rolls_back_ddl_and_allows_retry_without_overwriting_the_backup() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    legacy(&path)?;
    // Collide with the second v2 statement to interrupt an actual migration.
    Connection::open(&path)?.execute_batch("CREATE TABLE writer_build(sentinel INTEGER)")?;
    assert!(matches!(
        writer(&path, existing()),
        Err(StoreError::Database(_))
    ));
    let backup = dir.path().join("state.db.before-v1.bak");
    let bytes = std::fs::read(&backup)?;
    {
        let db = Connection::open(&path)?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 1);
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name = 'store_epochs'")?
                .exists([])?
        );
        db.execute_batch("DROP TABLE writer_build")?;
    }
    drop(writer(&path, existing())?);
    assert_eq!(std::fs::read(&backup)?, bytes);
    assert!(dir.path().join("state.db.before-v1-2.bak").is_file());
    Ok(())
}

#[test]
fn a_failed_restore_cannot_activate_a_backup_with_stale_grants() -> Result<()> {
    for fault in ["RAISE(ABORT, 'injected')", "RAISE(IGNORE)"] {
        check_failed_revocation(fault)?;
    }
    Ok(())
}

fn check_failed_revocation(fault: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    let db = writer(&path, super::create())?;
    db.execute_batch(&format!(
        "INSERT INTO principals VALUES (3, 1, 1);
         CREATE TRIGGER fail_revocation BEFORE UPDATE OF active ON principals
         BEGIN SELECT {fault}; END;",
    ))?;
    super::backup(&db, &copy)?;
    assert!(matches!(
        writer(&copy, super::restore(12)),
        Err(StoreError::Database(_) | StoreError::Corrupt)
    ));
    assert!(matches!(
        writer(&copy, existing()),
        Err(StoreError::WrongEpoch)
    ));
    let isolated = Connection::open(&copy)?;
    let epoch: i64 = isolated.query_row("SELECT store_epoch FROM store_meta", [], |r| r.get(0))?;
    assert_eq!(epoch, 11);
    let count: i64 = isolated.query_row("SELECT count(*) FROM store_epochs", [], |r| r.get(0))?;
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn a_header_identity_must_agree_with_the_durable_epoch_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    writer(&path, super::create())?.execute("UPDATE store_meta SET store_epoch = 12", [])?;
    let unexpected = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, unexpected),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
