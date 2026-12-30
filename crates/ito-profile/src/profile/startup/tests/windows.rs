//! Leave a live owner record without reading through a conflicting handle.

use super::*;
use std::fs;

pub(super) fn lose_descriptor(options: &ProfileOptions, life: &Path) -> (Vec<u8>, Vec<u8>) {
    let released = fs::read(life).expect("released");
    let (db, owner) =
        ProcessLock::open(&options.database, options.expected, SystemClock).expect("live owner");
    db.close().expect("close");
    // Fail the single-link check at cancellation so the unused reservation
    // drops its descriptor without publishing a release.
    let alias = options.database.with_extension("alias");
    fs::hard_link(&options.database, &alias).expect("extra name");
    assert!(matches!(
        owner.cancel_startup(),
        Err(ito_sqlite::StoreError::Configuration)
    ));
    fs::remove_file(alias).expect("restore original name");
    (fs::read(life).expect("active"), released)
}
