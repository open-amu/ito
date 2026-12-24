//! Ask Darwin to begin writing a borrowed file without changing its cache policy.

use std::{fs::File, io, os::fd::AsRawFd};

// Darwin <sys/fcntl.h>. libc does not export this command. Unlike
// F_FULLFSYNC it requests VNOP_FSYNC with MNT_NOWAIT.
const F_FLUSH_DATA: libc::c_int = 40;

pub(crate) fn request(file: &File) -> io::Result<()> {
    // SAFETY: The borrow keeps the descriptor valid. F_FLUSH_DATA has no
    // pointer arguments and neither retains the descriptor nor changes its owner.
    #[expect(unsafe_code, reason = "Darwin has no safe F_FLUSH_DATA wrapper")]
    let result = unsafe { libc::fcntl(file.as_raw_fd(), F_FLUSH_DATA, 0_i32) };
    if result == -1 {
        return Err(classify(io::Error::last_os_error()));
    }
    Ok(())
}

fn classify(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(libc::ENOTSUP | libc::ENOTTY | libc::ENOSYS) => io::ErrorKind::Unsupported.into(),
        _ => error,
    }
}

#[cfg(test)]
mod tests;
