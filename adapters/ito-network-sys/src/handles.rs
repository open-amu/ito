//! Bound the cost of sampling even when the descriptor limit is unlimited.
//! No descriptor is opened, reserved or closed by the sampler.

#[cfg(all(unix, test))]
mod tests;

use std::io;

/// Count at most `needed` free descriptor slots below the current soft
/// limit, examining only the first 8,192 slots. Other threads can consume
/// slots during or after this call. Discard a failed sample and retry on
/// the next open. Windows has no equivalent limit and returns `None`.
#[cfg(unix)]
pub fn free_handles(needed: u32) -> io::Result<Option<u32>> {
    if needed == 0 {
        return Ok(Some(0));
    }
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: The local limit is writable and exclusively borrowed for
    // this synchronous call. getrlimit retains no pointer.
    #[expect(unsafe_code, reason = "read the process descriptor limit")]
    let result = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    scan(limit.rlim_cur, needed, flags).map(Some)
}

#[cfg(unix)]
fn scan(
    soft: libc::rlim_t,
    needed: u32,
    mut probe: impl FnMut(libc::c_int) -> io::Result<libc::c_int>,
) -> io::Result<u32> {
    let end = libc::c_int::try_from(soft.min(8192)).map_err(|_| io::ErrorKind::InvalidData)?;
    let mut free = 0;
    for fd in 0..end {
        if free == needed {
            break;
        }
        match probe(fd) {
            Ok(_) => {}
            Err(error) if error.raw_os_error() == Some(libc::EBADF) => free += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(free)
}

#[cfg(unix)]
fn flags(fd: libc::c_int) -> io::Result<libc::c_int> {
    // SAFETY: F_GETFD takes no extra argument or ownership. The kernel
    // validates the numeric slot even if another thread just closed it.
    #[expect(unsafe_code, reason = "read descriptor flags")]
    let result = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

/// Windows has no equivalent process descriptor limit.
#[cfg(not(unix))]
pub fn free_handles(_needed: u32) -> io::Result<Option<u32>> {
    Ok(None)
}
