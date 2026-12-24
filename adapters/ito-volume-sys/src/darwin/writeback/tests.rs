//! An unsupported optimization may fall back. A writeback failure may not.

use super::{classify, io};

#[test]
fn a_missing_command_is_distinct_from_io_or_permission_failures() {
    for code in [libc::ENOTSUP, libc::ENOTTY, libc::ENOSYS] {
        assert_eq!(
            classify(io::Error::from_raw_os_error(code)).kind(),
            io::ErrorKind::Unsupported
        );
    }
    for code in [
        libc::EIO,
        libc::ENOSPC,
        libc::EBADF,
        libc::EINTR,
        libc::EACCES,
    ] {
        assert_eq!(
            classify(io::Error::from_raw_os_error(code)).raw_os_error(),
            Some(code)
        );
    }
}
