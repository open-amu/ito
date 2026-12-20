mod migration;

use super::{OpenMode, backup, reader, writer};
use crate::{Result, StoreError};
use ito_ports::service::{ProfileId, StoreEpoch};

fn profile(id: u64) -> ProfileId {
    ProfileId::new(id).expect("positive profile")
}

fn epoch(id: u64) -> StoreEpoch {
    StoreEpoch::new(id).expect("positive epoch")
}

fn create() -> OpenMode {
    OpenMode::Create {
        profile: profile(7),
        epoch: epoch(11),
    }
}

fn existing() -> OpenMode {
    OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(11),
    }
}

fn restore(next: u64) -> OpenMode {
    OpenMode::Restore {
        profile: profile(7),
        previous: epoch(11),
        epoch: epoch(next),
    }
}

#[test]
fn each_writer_verifies_durability_and_records_the_actual_sqlite_build() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    for mode in [create(), existing()] {
        let db = writer(&path, mode)?;
        let journal: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        assert_eq!(journal, "wal");
        let sync: i32 = db.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        assert_eq!(sync, 2);
        let fk: bool = db.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        assert!(fk);
        let recorded: bool = db.query_row(
            "SELECT sqlite_version = sqlite_version() AND source_id = sqlite_source_id()
             AND instr(compile_options, 'THREADSAFE=') > 0 FROM writer_build",
            [],
            |row| row.get(0),
        )?;
        assert!(recorded);
        let read = reader(&path)?;
        assert!(read.execute("DELETE FROM store_meta", []).is_err());
    }
    Ok(())
}

#[test]
fn missing_empty_and_orphaned_files_are_never_silently_initialized() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    assert!(matches!(
        writer(&path, existing()),
        Err(StoreError::Missing)
    ));
    assert!(matches!(reader(&path), Err(StoreError::Missing)));
    assert!(!path.exists());
    let journal = dir.path().join("state.db-wal");
    std::fs::write(&journal, b"orphaned")?;
    assert!(matches!(
        writer(&path, create()),
        Err(StoreError::AlreadyExists)
    ));
    assert!(!path.exists());
    let empty = dir.path().join("empty.db");
    std::fs::write(&empty, b"")?;
    assert!(matches!(
        writer(&empty, create()),
        Err(StoreError::AlreadyExists)
    ));
    assert!(matches!(
        writer(&empty, existing()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert_eq!(empty.metadata()?.len(), 0);
    Ok(())
}

#[test]
fn restore_requires_a_new_epoch_and_preserves_live_wal_data_in_the_copy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source.db");
    let output = dir.path().join("copy.db");
    let db = writer(&source, create())?;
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
        writer(&source, restore(12)),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        writer(&output, existing()),
        Err(StoreError::WrongEpoch)
    ));
    for next in [10, 11] {
        assert!(matches!(
            writer(&output, restore(next)),
            Err(StoreError::WrongEpoch)
        ));
    }
    drop(writer(&output, restore(12))?);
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
        writer(&output, existing()),
        Err(StoreError::WrongEpoch)
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_second_filename_cannot_select_an_independent_wal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("state.db");
    let alias = dir.path().join("alias.db");
    let _db = writer(&source, create())?;
    std::fs::hard_link(&source, &alias)?;
    assert!(matches!(
        writer(&alias, existing()),
        Err(StoreError::Configuration)
    ));
    Ok(())
}

#[test]
fn an_unrepresentable_epoch_is_rejected_before_reserving_the_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(u64::MAX),
    };
    assert!(matches!(writer(&path, mode), Err(StoreError::OutOfRange)));
    assert!(!path.exists());
    Ok(())
}
