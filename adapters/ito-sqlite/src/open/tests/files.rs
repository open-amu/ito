//! Writers must open the intended file with durable settings and a single WAL.

use super::{create_mode, existing_mode};
use crate::open::{reader, writer};
use crate::{Result, StoreError};
use rusqlite::StatementStatus;

#[test]
fn each_writer_verifies_durability_and_records_the_actual_sqlite_build() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    for mode in [create_mode(), existing_mode()] {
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
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Missing)
    ));
    assert!(matches!(reader(&path), Err(StoreError::Missing)));
    assert!(!path.exists());
    let journal = dir.path().join("state.db-wal");
    std::fs::write(&journal, b"orphaned")?;
    assert!(matches!(
        writer(&path, create_mode()),
        Err(StoreError::AlreadyExists)
    ));
    assert!(!path.exists());
    let empty = dir.path().join("empty.db");
    std::fs::write(&empty, b"")?;
    assert!(matches!(
        writer(&empty, create_mode()),
        Err(StoreError::AlreadyExists)
    ));
    assert!(matches!(
        writer(&empty, existing_mode()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert_eq!(empty.metadata()?.len(), 0);
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn a_second_filename_cannot_select_an_independent_wal() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let source = dir.path().join("state.db");
    let alias = dir.path().join("alias.db");
    let _db = writer(&source, create_mode())?;
    std::fs::hard_link(&source, &alias)?;
    assert!(matches!(
        writer(&alias, existing_mode()),
        Err(StoreError::Configuration)
    ));
    Ok(())
}

#[test]
fn both_connections_keep_a_filtered_join_plan_when_binding_one() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let write = writer(&path, create_mode())?;
    let read = reader(&path)?;
    for db in [&write, &read] {
        let mut query = db.prepare(
            "SELECT count(*) FROM sqlite_schema a JOIN sqlite_schema b USING(name)
             WHERE a.rootpage=?1",
        )?;
        for _ in 0..2 {
            query.query_row([1], |row| row.get::<_, i64>(0))?;
        }
        assert_eq!(query.get_status(StatementStatus::RePrepare), 0);
    }
    Ok(())
}
