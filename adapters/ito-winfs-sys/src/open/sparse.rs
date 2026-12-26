//! Set the sparse flag on the new data stream before its owner can write
//! a distant piece. Never change the allocation policy of an existing file.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::windows::io::AsRawHandle,
    ptr::{null, null_mut},
};

use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};

use super::{Kind, child};

/// Exclusively create one private sparse file below a pinned directory.
/// The caller owns the synchronous handle and drops it on cancellation.
/// A refused flag leaves the new file unstamped. Abandon that reservation
/// rather than opening the name again or falling back to dense writes.
pub fn create_sparse_child(parent: &File, name: &OsStr) -> io::Result<File> {
    let file = child(parent, name, Kind::CreateFile)?;
    let mut returned = 0;
    // SAFETY: child returned a synchronous writable file. No input means
    // set the flag. The file and required byte count live until return.
    #[expect(unsafe_code, reason = "mark the new unnamed stream sparse")]
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}
