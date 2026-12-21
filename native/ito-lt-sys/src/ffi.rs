//! No raw pointers or callbacks cross the ABI. All calls return owned integers.

#![allow(unsafe_code)]

// SAFETY: These declarations mirror include/ito_lt.h. The bridge catches C++
// exceptions and requires no initialization, borrowed memory or mutable state.
unsafe extern "C" {
    fn ito_lt_abi_version() -> u32;
    fn ito_lt_library_version() -> u32;
}

pub(super) fn abi_version() -> u32 {
    // SAFETY: This no-argument version query is the first call on any bridge.
    unsafe { ito_lt_abi_version() }
}

pub(super) fn library_version() -> u32 {
    // SAFETY: The ABI was checked before this query. C++ owns and checks
    // the version string and returns zero on failure.
    unsafe { ito_lt_library_version() }
}
