//! A rejected borrow yields no usable digest. A short leaf must ignore its suffix.

use super::ito_native_v2_leaf;

#[test]
#[allow(unsafe_code)]
fn missing_empty_and_oversized_inputs_never_return_a_digest() {
    let bytes = [7_u8; 16385];
    for (ptr, size) in [
        (std::ptr::null(), 1),
        (bytes.as_ptr(), 0),
        (bytes.as_ptr(), 16385),
        (bytes.as_ptr(), u32::MAX),
    ] {
        // SAFETY: Invalid pointers or lengths are rejected before any borrow.
        let result = unsafe { ito_native_v2_leaf(ptr, size) };
        assert_eq!(result.ok, 0);
        assert_eq!(result.bytes, [0; 32]);
    }
}

#[test]
#[allow(unsafe_code)]
fn repeated_short_leaves_ignore_bytes_beyond_the_supplied_length() {
    let mut bytes = *b"abcd";
    for suffix in [0, 1, 255] {
        bytes[3] = suffix;
        // SAFETY: bytes contains three initialized input bytes until return.
        let result = unsafe { ito_native_v2_leaf(bytes.as_ptr(), 3) };
        assert_eq!(result.ok, 1);
        // FIPS 180-4 SHA-256 test vector for "abc".
        assert_eq!(
            result.bytes,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
