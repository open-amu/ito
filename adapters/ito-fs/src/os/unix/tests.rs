//! A future wider object identity cannot alias the same low Unix inode bits.

use super::{INODE_BYTES, Object, StoreFailure, append_inode};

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
