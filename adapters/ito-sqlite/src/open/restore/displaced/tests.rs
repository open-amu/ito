//! A private inspection must still report environmental failures.

use super::unreadable;
use rusqlite::{Error, ffi};

#[test]
fn inspection_does_not_convert_operational_errors_to_an_unreadable_identity() {
    for code in [
        ffi::SQLITE_CANTOPEN,
        ffi::SQLITE_CANTOPEN_FULLPATH,
        ffi::SQLITE_IOERR,
        ffi::SQLITE_IOERR_READ,
        ffi::SQLITE_READONLY,
        ffi::SQLITE_PERM,
        ffi::SQLITE_AUTH,
        ffi::SQLITE_BUSY,
        ffi::SQLITE_LOCKED,
        ffi::SQLITE_NOMEM,
        ffi::SQLITE_FULL,
    ] {
        let failure = Error::SqliteFailure(
            ffi::Error::new(code),
            Some("unsupported file format".into()),
        );
        assert!(!unreadable(&failure));
    }
    let other = Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_ERROR), None);
    assert!(!unreadable(&other));
}

#[test]
fn a_survey_requires_whole_main_pages_even_when_the_journal_can_supply_them() -> crate::Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = super::file::local_path(&dir.path().join("original"))?;
    super::file::reserve(&path)?;
    let db = super::file::write_connection(&path)?;
    db.execute_batch(
        "CREATE TABLE example(id INTEGER PRIMARY KEY); PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    drop(db);
    let mut saved = std::fs::read(&path)?;
    assert!(super::whole_main(&path)?);
    for end in [0, 7, saved.len() / 2, saved.len() - 1] {
        std::fs::write(&path, &saved[..end])?;
        assert!(!super::whole_main(&path)?);
    }
    saved[..16].fill(0);
    std::fs::write(&path, saved)?;
    assert!(!super::whole_main(&path)?);
    Ok(())
}
