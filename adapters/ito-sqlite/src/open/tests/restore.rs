//! Backup activation must advance the epoch, revoke grants and freeze inherited tasks atomically.

mod displaced;

use rusqlite::Connection;

use super::{create_mode, epoch, existing_mode, fixtures, profile, restore_mode};
use crate::open::{OpenMode, backup, reader, writer};
use crate::{Result, StoreError};

#[test]
fn restore_requires_a_new_epoch_and_preserves_live_wal_data_in_the_copy() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let source = dir.path().join("source.db");
    let output = dir.path().join("copy.db");
    let db = writer(&source, create_mode())?;
    db.execute_batch("PRAGMA wal_autocheckpoint = 0")?;
    db.execute("INSERT INTO principals VALUES (3, 1, 1)", [])?;
    db.execute(
        "INSERT INTO request_windows(window_id, principal_id, store_epoch, issued_at, expires_at)
         VALUES (19, 3, 11, 100, 200)",
        [],
    )?;
    backup(&reader(&source)?, &output)?;
    assert!(matches!(
        backup(&db, &output),
        Err(StoreError::AlreadyExists)
    ));
    assert!(matches!(
        writer(&source, restore_mode(12)),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        writer(&output, existing_mode()),
        Err(StoreError::WrongEpoch)
    ));
    for next in [10, 11] {
        assert!(matches!(
            writer(&output, restore_mode(next)),
            Err(StoreError::WrongEpoch)
        ));
    }
    drop(writer(&output, restore_mode(12))?);
    let reopened = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    let db2 = writer(&output, reopened)?;
    let window: i64 = db2.query_row("SELECT store_epoch FROM request_windows", [], |r| r.get(0))?;
    assert_eq!(window, 11);
    let original: i64 = db.query_row("SELECT store_epoch FROM store_meta", [], |r| r.get(0))?;
    assert_eq!(original, 11);
    for (conn, expected) in [(&db, true), (&db2, false)] {
        let granted: bool = conn.query_row(
            "SELECT active FROM principals WHERE principal_id = 3",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(granted, expected);
    }
    assert!(matches!(
        writer(&output, existing_mode()),
        Err(StoreError::WrongEpoch)
    ));
    Ok(())
}

#[test]
fn a_v2_backup_can_be_activated_directly_in_a_new_range() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    backup(&fixtures::v2_writer_history(&path)?, &copy)?;
    let db = writer(&copy, restore_mode(12))?;
    let totals: (u64, u64) = db.query_row(
        "SELECT count(*),sum(frozen) FROM events WHERE kind='restore_hold'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(totals, (2, 2));
    let state: (u64, u64) = db.query_row(
        "SELECT store_epoch, serial FROM identity_sequence",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(state, (12, 0));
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
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    let db = writer(&path, create_mode())?;
    db.execute_batch(&format!(
        "INSERT INTO principals VALUES (3, 1, 1);
         CREATE TRIGGER fail_revocation BEFORE UPDATE OF active ON principals
         BEGIN SELECT {fault}; END;",
    ))?;
    backup(&db, &copy)?;
    assert!(matches!(
        writer(&copy, restore_mode(12)),
        Err(StoreError::Database(_) | StoreError::Corrupt)
    ));
    assert!(matches!(
        writer(&copy, existing_mode()),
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
fn failing_the_second_hold_rolls_back_activation_and_the_first_hold() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let copy = dir.path().join("copy.db");
    drop(fixtures::v2_writer_history(&path)?);
    let db = writer(&path, existing_mode())?;
    db.execute_batch(
        "CREATE TRIGGER skip_second_hold BEFORE INSERT ON events
                      WHEN NEW.kind='restore_hold' AND NEW.task_id=2
                      BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    backup(&db, &copy)?;
    assert!(matches!(
        writer(&copy, restore_mode(12)),
        Err(StoreError::Corrupt)
    ));
    {
        let failed = Connection::open(&copy)?;
        let untouched: bool = failed.query_row(
            "SELECT m.store_epoch=11 AND s.store_epoch=11 AND high_water=11
                  AND NOT EXISTS (SELECT 1 FROM tasks WHERE frozen_after_restore=1)
                  AND NOT EXISTS (SELECT 1 FROM events WHERE kind='restore_hold')
             FROM store_meta m, identity_sequence s, event_cursor",
            [],
            |row| row.get(0),
        )?;
        assert!(untouched);
        failed.execute_batch("DROP TRIGGER skip_second_hold")?;
    }
    writer(&copy, restore_mode(12))?;
    Ok(())
}
