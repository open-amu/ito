//! A file flush alone cannot establish that the containing directory entry survived.

use std::{
    fs::File,
    io,
    os::windows::{fs::MetadataExt, io::AsRawHandle},
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FlushFileBuffers},
};

mod volume;
pub use volume::check_ntfs;

/// Synchronously flush a pinned directory after creating an entry. Open it
/// without following reparse points, with add-file, add-subdirectory and
/// synchronize access. The caller retains the handle until completion.
/// Failure leaves durability unknown. Retry on the same verified directory
/// before publishing any dependent state. There is no cancellation.
pub fn flush_directory(directory: &File) -> io::Result<()> {
    let metadata = directory.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if !metadata.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    // SAFETY: The borrow keeps this handle live through the synchronous flush.
    flush(directory.as_raw_handle())
}

fn flush(handle: HANDLE) -> io::Result<()> {
    // SAFETY: Win32 neither retains nor closes the borrowed handle. The only
    // other input is the invalid sentinel in the kernel error test.
    #[expect(unsafe_code, reason = "preserve the Win32 flush result")]
    if unsafe { FlushFileBuffers(handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
