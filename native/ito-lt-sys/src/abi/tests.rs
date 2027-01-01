//! A mismatched bridge must fail before any version-specific native call.

use super::*;

#[test]
fn a_bridge_with_the_smaller_connected_peer_page_is_rejected() {
    assert_eq!(verify(26, || LIBRARY_VERSION), Err(VersionError::Bridge));
    assert_eq!(ffi::abi_version(), ABI_VERSION);
}

#[test]
fn a_bridge_without_independent_unlimited_rates_is_rejected() {
    assert_eq!(verify(25, || LIBRARY_VERSION), Err(VersionError::Bridge));
    assert_eq!(ffi::abi_version(), ABI_VERSION);
}

#[test]
fn the_bridge_for_connected_peers_rejects_the_prior_abi() {
    assert_eq!(verify(24, || LIBRARY_VERSION), Err(VersionError::Bridge));
    assert_eq!(ffi::abi_version(), ABI_VERSION);
}

#[test]
fn an_incompatible_abi_never_calls_the_library() {
    for observed in [0, ABI_VERSION - 1, ABI_VERSION + 1, u32::MAX] {
        let mut called = false;
        let result = verify(observed, || {
            called = true;
            LIBRARY_VERSION
        });
        assert_eq!(result, Err(VersionError::Bridge));
        assert!(!called);
    }
}

#[test]
fn a_native_exception_or_an_unpinned_release_prevents_registration() {
    for observed in [0, LIBRARY_VERSION - 1, LIBRARY_VERSION + 1, u32::MAX] {
        assert_eq!(verify(ABI_VERSION, || observed), Err(VersionError::Library));
    }
}

#[test]
fn the_linked_library_passes_repeated_checks_without_a_session() {
    for _ in 0..32 {
        assert_eq!(check_abi(), Ok(()));
    }
}
