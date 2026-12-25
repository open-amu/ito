//! Neither a broken platform nor an unknown placeholder state proves absence.

use super::*;
use windows_sys::Win32::Storage::CloudFilters::{
    CF_PLACEHOLDER_STATE_INVALID, CF_PLACEHOLDER_STATE_PLACEHOLDER, CF_PLACEHOLDER_STATE_SYNC_ROOT,
};

#[test]
fn only_a_working_cloud_platform_and_no_placeholder_state_allow_an_unmarked_directory() {
    for placeholder_state in [
        CF_PLACEHOLDER_STATE_SYNC_ROOT,
        CF_PLACEHOLDER_STATE_PLACEHOLDER,
        CF_PLACEHOLDER_STATE_INVALID,
    ] {
        assert!(validate_state(S_OK, 1, placeholder_state).is_err());
    }
    assert!(validate_state(NO_FUNCTION, 1, CF_PLACEHOLDER_STATE_NO_STATES).is_err());
    assert!(validate_state(S_OK, 0, CF_PLACEHOLDER_STATE_NO_STATES).is_err());
    assert!(validate_state(S_OK, 1, CF_PLACEHOLDER_STATE_NO_STATES).is_ok());
}

#[test]
fn a_sync_root_or_failed_query_cannot_be_overridden_by_clear_attributes() {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_SUPPORTED};

    for result in [
        S_OK,
        hresult(ERROR_NOT_SUPPORTED),
        hresult(ERROR_ACCESS_DENIED),
    ] {
        assert!(resolve_probe(result, || Ok(())).is_err());
    }
    for result in [ABSENT, LOCAL] {
        assert!(resolve_probe(result, || panic!("unexpected fallback")).is_ok());
    }
    assert!(resolve_probe(NO_FUNCTION, || Err(io::ErrorKind::Unsupported.into())).is_err());
    assert!(resolve_probe(NO_FUNCTION, || Ok(())).is_ok());
}
