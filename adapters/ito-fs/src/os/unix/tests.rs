//! Preserve Unix record widths and distinguish exhausted space from transient failures.

use super::{Errno, INODE_BYTES, Object, StoreFailure, append_inode, failure};

#[test]
fn quota_and_volume_exhaustion_both_report_full() {
    assert_eq!(failure(Errno::NOSPC), StoreFailure::Full);
    assert_eq!(failure(Errno::DQUOT), StoreFailure::Full);
    assert_eq!(failure(Errno::IO), StoreFailure::Unavailable);
    assert_eq!(failure(Errno::ACCESS), StoreFailure::Unauthorized);
    assert_eq!(failure(Errno::MFILE), StoreFailure::Busy);
}

#[test]
fn unix_records_reject_wide_object_numbers_without_truncating_or_appending() {
    let mut record = Vec::new();
    append_inode(&mut record, Object::new(7, u64::MAX.into())).expect("Unix inode");
    assert_eq!(record, [0xff; INODE_BYTES]);
    assert_eq!(
        append_inode(&mut record, Object::new(7, 1 << 64)),
        Err(StoreFailure::Unavailable)
    );
    assert_eq!(record, [0xff; 8]);
    assert_ne!(Object::new(7, 1 << 64).inode(), Object::new(7, 0).inode());
}
