//! Request zombies explicitly. A stopped owner keeps its original start
//! time and can still resume after a forced unmount.

use super::{ProcessIdentity, boot_uuid};
use std::{io, process};

pub(super) fn current() -> Option<ProcessIdentity> {
    let mut uuid = [0; 37];
    let mut length = uuid.len();
    // SAFETY: The name is NUL-terminated. Darwin borrows the exclusive
    // buffer and its exact size for this read-only call.
    #[expect(unsafe_code, reason = "Darwin boot UUID requires sysctl")]
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            uuid.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || length != uuid.len() || uuid[36] != 0 {
        return None;
    }
    let pid = process::id();
    Some(ProcessIdentity {
        boot: boot_uuid(&uuid[..36])?,
        pid,
        start: lookup(pid).ok()??,
        pid_namespace: 0,
        time_namespace: 0,
    })
}

const SIZE: i32 = size_of::<libc::proc_bsdinfo>() as i32;

fn buffer() -> libc::proc_bsdinfo {
    // SAFETY: Every field in Darwin's proc_bsdinfo is an integer or an
    // array of integers. Initialize even the fields libproc may skip.
    #[expect(unsafe_code, reason = "libc exposes no empty proc_bsdinfo constructor")]
    unsafe {
        std::mem::zeroed()
    }
}

pub(super) fn lookup(pid: u32) -> io::Result<Option<u64>> {
    let mut info = buffer();
    // SAFETY: PROC_PIDTBSDINFO writes a single proc_bsdinfo into this
    // exclusively borrowed allocation of SIZE bytes and retains no pointers.
    #[expect(unsafe_code, reason = "Darwin process observation requires libproc")]
    let received = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            1,
            (&raw mut info).cast(),
            SIZE,
        )
    };
    if received <= 0 {
        return failed(io::Error::last_os_error());
    }
    decode(pid, received, &info)
}

fn failed(error: io::Error) -> io::Result<Option<u64>> {
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn decode(pid: u32, received: i32, info: &libc::proc_bsdinfo) -> io::Result<Option<u64>> {
    if received != SIZE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if info.pbi_pid != pid || info.pbi_start_tvsec == 0 || info.pbi_start_tvusec >= 1_000_000 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let start = info
        .pbi_start_tvsec
        .checked_mul(1_000_000)
        .and_then(|s| s.checked_add(info.pbi_start_tvusec))
        .ok_or(io::ErrorKind::InvalidData)?;
    match info.pbi_status {
        libc::SZOMB => Ok(None),
        libc::SIDL | libc::SRUN | libc::SSLEEP | libc::SSTOP => Ok(Some(start)),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
mod tests;
