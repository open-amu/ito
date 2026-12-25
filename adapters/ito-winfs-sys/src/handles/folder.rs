//! Resolve the per-user lock directory independently of the process environment.

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use windows_sys::Win32::{
    Foundation::S_OK,
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

/// Locate the current user's local application directory. The caller still
/// has to validate every component and the private lock directory.
pub fn local_app_data() -> io::Result<PathBuf> {
    let mut raw = ptr::null_mut();
    // SAFETY: The shell initializes the output for the current user. On
    // success the allocation is a terminated UTF-16 string. Copy it before
    // freeing the shell allocation exactly once, including on failure.
    #[expect(
        unsafe_code,
        reason = "use the known folder instead of an environment variable"
    )]
    unsafe {
        let status = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, ptr::null_mut(), &mut raw);
        let result = if status == S_OK && !raw.is_null() {
            let mut length = 0;
            while *raw.add(length) != 0 {
                length += 1;
            }
            let units = std::slice::from_raw_parts(raw, length);
            Ok(PathBuf::from(OsString::from_wide(units)))
        } else {
            Err(io::ErrorKind::NotFound.into())
        };
        CoTaskMemFree(raw.cast());
        result
    }
}
