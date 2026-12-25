//! Check native bounds and invalid sentinels without inventing an owned File.

use super::*;

#[test]
fn neither_invalid_handle_sentinel_can_become_an_owned_file() {
    assert!(check_handle(null_mut()).is_err());
    assert!(check_handle(INVALID_HANDLE_VALUE).is_err());
}

#[test]
fn a_native_string_length_overflow_never_reaches_the_kernel() {
    let mut long = vec![0; 1 << 15];
    let error = open(None, &mut long, Request::Probe).expect_err("byte length");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}
