//! A process number is local to this system and can be reused. A process
//! object may outlive its last thread as long as someone holds a handle.

use super::OwnerState;
use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    process,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    },
};

const OBSERVE: PROCESS_ACCESS_RIGHTS = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;

/// A Windows process observation. The caller checks record integrity,
/// file identity and lock ownership separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    /// Local process number.
    pub pid: u32,
    /// Creation FILETIME, in 100 ns units since 1601-01-01 UTC.
    pub start: u64,
}

impl ProcessIdentity {
    /// Read this process's creation time without acquiring an owned handle.
    pub fn current() -> Option<Self> {
        // SAFETY: Windows lends the current process pseudo-handle throughout
        // this call. The borrow never closes it or leaves this function.
        #[expect(unsafe_code, reason = "borrow the current process pseudo-handle")]
        let process = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
        Some(Self {
            pid: process::id(),
            start: creation(process)?,
        })
    }

    /// Inspect one process on the local system. Keep one non-inheritable
    /// handle through the time query and zero-time wait, then close it on
    /// every return. No asynchronous work survives the call.
    pub fn observe(&self) -> OwnerState {
        // PID zero is idle. Opening it fails with the same error as an
        // unassigned number, so reject an incomplete record first.
        if self.pid == 0 || self.start == 0 {
            return OwnerState::Unknown;
        }
        self.classify(open(self.pid, OBSERVE))
    }

    fn classify(&self, opened: io::Result<OwnedHandle>) -> OwnerState {
        let process = match opened {
            Ok(process) => process,
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {
                return OwnerState::Gone;
            }
            Err(_) => return OwnerState::Unknown,
        };
        let Some(start) = creation(process.as_handle()) else {
            return OwnerState::Unknown;
        };
        let same_process = start == self.start;
        // SAFETY: The sole owner keeps the handle live until this synchronous
        // poll returns. The process object signals even for exit code 259.
        #[expect(unsafe_code, reason = "poll the observed process object")]
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT if same_process => OwnerState::Alive,
            WAIT_TIMEOUT | WAIT_OBJECT_0 => OwnerState::Gone,
            _ => OwnerState::Unknown,
        }
    }
}

fn open(pid: u32, rights: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    // SAFETY: OpenProcess takes only scalar inputs. A non-null result is
    // a new, non-inheritable process handle transferred once to OwnedHandle.
    #[expect(unsafe_code, reason = "own one process handle for the observation")]
    unsafe {
        let handle = OpenProcess(rights, 0, pid);
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

fn creation(process: BorrowedHandle<'_>) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: The borrow keeps the process handle valid. Four independent
    // FILETIME outputs live through the call, which retains no pointers.
    #[expect(unsafe_code, reason = "query the kernel's process creation time")]
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let start = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (start != 0).then_some(start)
}

#[cfg(test)]
mod tests;
