//! KERN_PROC_PID exposes the same start time for the caller and for a
//! process of another user that has taken over the recorded PID.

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
        boottime_offset_ns: 0,
    })
}

// The 64-bit Darwin SDK defines kinfo_proc in sys/sysctl.h, starting
// with extern_proc in sys/proc.h. libc omits the type. Only these three
// fields are read. Never decode a reply of a different size.
#[repr(C)]
struct KinfoProc {
    start: libc::timeval,
    _pointers_and_flags: [u8; 20],
    status: u8,
    pid: libc::pid_t,
    _rest: [u8; 604],
}

const SIZE: usize = size_of::<KinfoProc>();
const _: () = {
    assert!(SIZE == 648);
    assert!(std::mem::offset_of!(KinfoProc, status) == 36);
    assert!(std::mem::offset_of!(KinfoProc, pid) == 40);
};

fn buffer() -> KinfoProc {
    KinfoProc {
        start: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        _pointers_and_flags: [0; 20],
        status: 0,
        pid: 0,
        _rest: [0; 604],
    }
}

pub(super) fn lookup(pid: u32) -> io::Result<Option<u64>> {
    let mut info = buffer();
    let mut length = SIZE;
    let mut name = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        pid as i32,
    ];
    // SAFETY: name has exactly the supplied number of integers. The
    // writable buffer has length SIZE and contains only integer fields.
    // sysctl retains neither it nor the length pointer after the call.
    #[expect(unsafe_code, reason = "Darwin KERN_PROC_PID requires sysctl")]
    let status = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as libc::c_uint,
            (&raw mut info).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    decode(pid, length, &info)
}

fn decode(pid: u32, received: usize, info: &KinfoProc) -> io::Result<Option<u64>> {
    use io::ErrorKind::InvalidData;
    // Only a successful empty reply means that no such PID exists.
    if received == 0 {
        return Ok(None);
    }
    if received != SIZE || info.pid <= 0 || info.pid as u32 != pid {
        return Err(InvalidData.into());
    }
    let seconds = info.start.tv_sec;
    let micros = info.start.tv_usec;
    if seconds <= 0 || !(0..1_000_000).contains(&micros) {
        return Err(InvalidData.into());
    }
    let start = (seconds as u64)
        .checked_mul(1_000_000)
        .and_then(|s| s.checked_add(micros as u64))
        .ok_or(InvalidData)?;
    match u32::from(info.status) {
        libc::SZOMB => Ok(None),
        libc::SIDL | libc::SRUN | libc::SSLEEP | libc::SSTOP => Ok(Some(start)),
        _ => Err(InvalidData.into()),
    }
}

#[cfg(test)]
mod tests;
