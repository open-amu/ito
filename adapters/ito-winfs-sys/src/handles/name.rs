//! Use the stored long name for SQLite's adjacent files. A second spelling
//! of the database must never select a second lock or journal.

use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
};
use windows_sys::Win32::{
    Foundation::ERROR_FILENAME_EXCED_RANGE,
    Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_NONE},
};

/// Read the final component of a pinned file's normalized name without a
/// volume prefix. The caller keeps the handle and must verify the returned
/// component under its original parent before reopening the file by name.
pub fn normalized_name(file: &File) -> io::Result<OsString> {
    let mut path = [0; 512];
    // SAFETY: The file and UTF-16 buffer outlive the synchronous query.
    // A required length that does not fit never indexes the returned data.
    #[expect(unsafe_code, reason = "resolve short names on the pinned object")]
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            FILE_NAME_NORMALIZED | VOLUME_NAME_NONE,
        )
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= path.len() {
        return Err(io::Error::from_raw_os_error(
            ERROR_FILENAME_EXCED_RANGE as i32,
        ));
    }
    let name = path[..len]
        .rsplit(|unit| *unit == u16::from(b'\\'))
        .next()
        .filter(|name| !name.is_empty())
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok(OsString::from_wide(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_spelling_survives_a_different_directory_prefix() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let name = "profile with spaces-文件.db";
        let path = temp.path().join(name);
        let file = File::create_new(&path)?;
        assert_eq!(normalized_name(&file)?, name);
        assert_eq!(normalized_name(&File::open(path.canonicalize()?)?)?, name);
        Ok(())
    }
}
