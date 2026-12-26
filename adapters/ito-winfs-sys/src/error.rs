//! Translate native failures before Win32 loses their distinctions.

use std::io;

use windows_sys::Win32::Foundation::*;

pub(crate) fn nt_error(status: i32) -> io::Error {
    let code = match status {
        STATUS_INSUFFICIENT_RESOURCES => ERROR_TOO_MANY_OPEN_FILES,
        STATUS_DELETE_PENDING => ERROR_DELETE_PENDING,
        STATUS_NAME_TOO_LONG => ERROR_FILENAME_EXCED_RANGE,
        STATUS_OBJECT_NAME_COLLISION => ERROR_FILE_EXISTS,
        STATUS_ACCESS_DENIED
        | STATUS_REPARSE_POINT_ENCOUNTERED
        | STATUS_STOPPED_ON_SYMLINK
        | STATUS_FILE_IS_A_DIRECTORY
        | STATUS_NOT_A_DIRECTORY
        | STATUS_TOO_MANY_LINKS
        | STATUS_OBJECT_NAME_INVALID => ERROR_ACCESS_DENIED,
        // Both warning and error statuses in the cloud-file family
        // indicate a provider-managed object, even when it is offline.
        status if status as u32 & 0x3fff_ff00 == 0xcf00 => ERROR_ACCESS_DENIED,
        _ => {
            // SAFETY: The conversion takes only a status value and holds no resources.
            #[expect(unsafe_code, reason = "preserve Win32 errors from native opens")]
            unsafe {
                RtlNtStatusToDosError(status)
            }
        }
    };
    io::Error::from_raw_os_error(code as i32)
}

/// A storage policy can retry contention and separate capacity from access failures.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Contention or temporary lack of handles. Retry after backoff.
    Busy,
    /// Refused object, name or permission. Select a different location.
    Unauthorized,
    /// A name exceeds the filesystem limit.
    OutOfRange,
    /// Free space or quota is exhausted.
    Full,
    /// Missing or unsupported storage, or another I/O failure.
    Unavailable,
}

/// Classify a failed open, check or lock. Does not retry or touch the handle.
pub fn classify(error: &io::Error) -> Failure {
    // SAFETY: Only the recorded error code is inspected.
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_TOO_MANY_OPEN_FILES) => {
            Failure::Busy
        }
        Some(
            ERROR_ACCESS_DENIED
            | ERROR_FILE_EXISTS
            | ERROR_ALREADY_EXISTS
            | ERROR_NOT_SAME_DEVICE
            | ERROR_CANT_ACCESS_FILE,
        ) => Failure::Unauthorized,
        Some(ERROR_FILENAME_EXCED_RANGE) => Failure::OutOfRange,
        Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL | ERROR_DISK_QUOTA_EXCEEDED) => Failure::Full,
        None if matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied
                | io::ErrorKind::NotADirectory
                | io::ErrorKind::IsADirectory
                | io::ErrorKind::AlreadyExists
        ) =>
        {
            Failure::Unauthorized
        }
        _ => Failure::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_errors_keep_policy_after_translation() {
        for (code, expected) in [
            (STATUS_INSUFFICIENT_RESOURCES, Failure::Busy),
            (STATUS_SHARING_VIOLATION, Failure::Busy),
            (STATUS_OBJECT_NAME_COLLISION, Failure::Unauthorized),
            (STATUS_REPARSE_POINT_ENCOUNTERED, Failure::Unauthorized),
            (STATUS_STOPPED_ON_SYMLINK, Failure::Unauthorized),
            (STATUS_FILE_IS_A_DIRECTORY, Failure::Unauthorized),
            (STATUS_NOT_A_DIRECTORY, Failure::Unauthorized),
            (STATUS_CLOUD_FILE_NOT_IN_SYNC, Failure::Unauthorized),
            (
                STATUS_CLOUD_FILE_PROPERTY_BLOB_TOO_LARGE,
                Failure::Unauthorized,
            ),
            (STATUS_NAME_TOO_LONG, Failure::OutOfRange),
            (STATUS_DISK_FULL, Failure::Full),
            (STATUS_DELETE_PENDING, Failure::Unavailable),
            (STATUS_OBJECT_NAME_NOT_FOUND, Failure::Unavailable),
        ] {
            assert_eq!(classify(&nt_error(code)), expected, "{code:#x}");
        }
    }

    #[test]
    fn windows_errors_keep_contention_and_quota_distinct() {
        for (code, expected) in [
            (ERROR_LOCK_VIOLATION, Failure::Busy),
            (ERROR_DISK_FULL, Failure::Full),
            (ERROR_DISK_QUOTA_EXCEEDED, Failure::Full),
            (ERROR_HANDLE_DISK_FULL, Failure::Full),
            (ERROR_CANT_ACCESS_FILE, Failure::Unauthorized),
            (ERROR_ALREADY_EXISTS, Failure::Unauthorized),
            (ERROR_NOT_SAME_DEVICE, Failure::Unauthorized),
            (ERROR_NOT_READY, Failure::Unavailable),
        ] {
            assert_eq!(
                classify(&io::Error::from_raw_os_error(code as i32)),
                expected
            );
        }
    }
}
