//! The native bridge uses zero for no request. Every positive u64 is distinct.

use super::ReadId;

#[test]
fn read_ids_reject_zero_and_preserve_the_full_native_range() {
    assert_eq!(ReadId::new(0), None);
    let first = ReadId::new(1).expect("first request");
    let last = ReadId::new(u64::MAX).expect("last request");
    assert_eq!(first.get(), 1);
    assert_eq!(last.get(), u64::MAX);
    assert!(last > first);
}
