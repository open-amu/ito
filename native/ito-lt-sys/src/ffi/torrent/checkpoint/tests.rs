//! A malformed native length or partial write must never become a checkpoint.

use super::{MAX_PIECES, NativeError, decode, size};

#[test]
fn only_a_complete_bounded_vector_of_binary_observations_is_admitted() {
    let limit = MAX_PIECES as u32;
    let flags = vec![1; MAX_PIECES];
    assert_eq!(decode(limit, &flags), Ok(vec![true; MAX_PIECES]));
    for count in [0, limit + 1, u32::MAX] {
        assert_eq!(size(count), Err(NativeError::Protocol));
    }
    for flags in [&[1, 0, 2][..], &[0, 1, u8::MAX], &[0, 0], &[1, 1, 1, 1]] {
        assert_eq!(decode(3, flags), Err(NativeError::Protocol));
    }
    assert_eq!(decode(3, &[1, 0, 1]), Ok(vec![true, false, true]));
}
