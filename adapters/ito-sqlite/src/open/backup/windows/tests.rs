//! Exercise failures on each side of the write-through rename. Only the
//! published copy or a competing writer's file may remain.

use std::{fs, os::windows::fs::MetadataExt};

use super::*;
use crate::open::{file, schema};

fn source() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE sample(value INTEGER) STRICT; INSERT INTO sample VALUES (42)")?;
    Ok(db)
}

#[test]
fn an_orphaned_staging_sidecar_rejects_the_candidate_before_creation() -> Result<()> {
    let scratch = crate::fixture::tempdir()?;
    let path = scratch.path().join("_staging");
    let directory = Directory::open(&path)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let orphan = scratch.path().join(format!("_staging{suffix}"));
        fs::write(&orphan, b"orphan")?;
        assert_eq!(
            reserve(&directory, &path)
                .expect_err("orphaned sidecar")
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!path.try_exists()?);
        assert_eq!(fs::read(&orphan)?, b"orphan");
        fs::remove_file(orphan)?;
    }
    Ok(())
}

#[test]
fn a_failed_integrity_check_closes_the_staging_handle_before_cleanup() -> Result<()> {
    let scratch = crate::fixture::tempdir()?;
    let db = source()?;
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         CREATE TABLE parent(id INTEGER PRIMARY KEY) STRICT;
         CREATE TABLE child(id INTEGER REFERENCES parent(id)) STRICT;
         INSERT INTO child VALUES (1)",
    )?;
    let result = publish(&db, &scratch.path().join("copy.db"), None, || Ok(()));
    assert!(matches!(result, Err(StoreError::Corrupt)));
    assert_eq!(fs::read_dir(scratch.path())?.count(), 0);
    Ok(())
}

#[test]
fn another_writer_winning_after_the_last_check_keeps_its_backup() -> Result<()> {
    let scratch = crate::fixture::tempdir()?;
    let path = scratch.path().join("copy.db");
    let directory = Directory::open(&path)?;
    let flush = open::flush_handle(&directory.parent)?;
    let staging = stage(&source()?, &directory, &path, None)?;
    directory.check_vacant(&path)?;
    fs::write(&path, b"winner")?;
    assert!(matches!(
        install(staging, &path, &flush),
        Err(StoreError::AlreadyExists)
    ));
    assert_eq!(fs::read(&path)?, b"winner");
    assert_eq!(fs::read_dir(scratch.path())?.count(), 1);
    Ok(())
}

#[test]
fn a_failed_directory_flush_reports_uncertainty_and_keeps_the_complete_backup() -> Result<()> {
    const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
    let scratch = crate::fixture::tempdir()?;
    let path = scratch.path().join("copy.db");
    let directory = Directory::open(&path)?;
    let staging = stage(&source()?, &directory, &path, None)?;
    // A regular file deterministically fails the directory-only flush.
    let invalid = tempfile::tempfile()?;
    assert!(matches!(
        install(staging, &path, &invalid),
        Err(StoreError::OutcomeUnknown)
    ));
    assert_eq!(fs::read_dir(scratch.path())?.count(), 1);
    let file = File::open(&path)?;
    sys::check_protected(&file)?;
    assert_eq!(
        file.metadata()?.file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
        0
    );
    let copy = file::read_only(&path)?;
    let marker: i32 = copy.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let value: i64 = copy.query_row("SELECT value FROM sample", [], |r| r.get(0))?;
    assert_eq!(marker, schema::BACKUP);
    assert_eq!(value, 42);
    Ok(())
}
