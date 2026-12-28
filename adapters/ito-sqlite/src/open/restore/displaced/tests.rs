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
