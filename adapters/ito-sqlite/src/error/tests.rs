//! Local diagnostics can contain user input even when the operation never committed.

use std::{error::Error, io};

use super::{StoreError, StoreFailure};

#[test]
fn native_details_stay_in_the_local_source_chain_across_commit_outcomes() {
    let private = "/private/profile/user-data";
    let cases = [
        (
            StoreError::Io(io::Error::other(private)),
            StoreFailure::Unavailable,
        ),
        (
            StoreError::Database(rusqlite::Error::InvalidParameterName(private.into())),
            StoreFailure::Unavailable,
        ),
        (
            StoreError::Commit(rusqlite::Error::InvalidParameterName(private.into())),
            StoreFailure::OutcomeUnknown,
        ),
    ];
    for (local, expected) in cases {
        assert!(
            local
                .source()
                .expect("local cause")
                .to_string()
                .contains(private)
        );
        let message = local.to_string();
        assert!(!message.contains(private));
        assert_eq!(message, message.to_ascii_lowercase());
        let public = StoreFailure::from(local);
        assert_eq!(public, expected);
        assert!(!public.to_string().contains(private));
    }
}

#[test]
fn mismatched_inputs_tell_the_host_which_operation_needs_attention() {
    for (failure, description) in [
        (StoreFailure::UnmatchedBinding, "unmatched control binding"),
        (StoreFailure::UnmatchedReply, "unmatched control reply"),
        (StoreFailure::UnmatchedEvidence, "unmatched create evidence"),
    ] {
        assert_eq!(failure.to_string(), description);
    }
}

#[cfg(windows)]
#[test]
fn windows_disk_and_quota_exhaustion_reach_the_host_as_full() {
    // ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL, ERROR_DISK_QUOTA_EXCEEDED.
    for code in [112, 39, 1295] {
        let error = StoreError::Io(io::Error::from_raw_os_error(code));
        assert_eq!(StoreFailure::from(error), StoreFailure::Full);
    }
}
