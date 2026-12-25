//! Reopen the pinned directory itself. A scan gets its own synchronous
//! cursor, unaffected by a caller's existing enumeration or async mode.

use std::{
    fs::File,
    io,
    os::windows::io::AsRawHandle,
    ptr::{null, null_mut},
};

use windows_sys::{
    Wdk::Storage::FileSystem::{FileNamesInformation, NtQueryDirectoryFile},
    Win32::{Foundation::STATUS_NO_MORE_FILES, System::IO::IO_STATUS_BLOCK},
};

use super::{
    Kind,
    native::{self, Request},
    require_directory,
};
use crate::{handles::identity, nt_error};

fn reopen(directory: &File, request: Request) -> io::Result<File> {
    require_directory(directory)?;
    // An empty NT name denotes the pinned directory itself. Require the
    // directory type even on reopen and never follow a reparse point.
    let file = native::open(Some(directory), &mut [], request)?;
    require_directory(&file)?;
    if identity(&file)? != identity(directory)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

/// Obtain one synchronous handle with the minimum directory flush rights.
/// Drop it after flushing. The original directory stays open.
pub fn flush_handle(directory: &File) -> io::Result<File> {
    // SAFETY: The borrow pins the original throughout the independent reopen.
    reopen(directory, Request::FlushDirectory)
}

/// Confirm the absence of children, ignoring only the two dot entries.
/// A separate synchronous scan handle is released on every return.
pub fn is_empty(directory: &File) -> io::Result<bool> {
    let scan = reopen(directory, Request::Child(Kind::Directory))?;
    // After two dot entries the next call must find a real child or EOF.
    for index in 0..3 {
        let mut entry = Name::default();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: The independent synchronous scan cannot leave pending I/O.
        // Name has the FILE_NAMES_INFORMATION prefix and room for one
        // complete name. The kernel retains no buffers after this call.
        #[expect(unsafe_code, reason = "enumerate one entry of a pinned directory")]
        let result = unsafe {
            NtQueryDirectoryFile(
                scan.as_raw_handle(),
                null_mut(),
                None,
                null(),
                &mut status,
                (&raw mut entry).cast(),
                size_of::<Name>() as u32,
                FileNamesInformation,
                true,
                null(),
                index == 0,
            )
        };
        if result == STATUS_NO_MORE_FILES {
            return Ok(true);
        }
        if result < 0 {
            return Err(nt_error(result));
        }
        if !entry.is_dot(status.Information)? {
            return Ok(false);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

#[repr(C, align(8))]
struct Name {
    next: u32,
    index: u32,
    length: u32,
    units: [u16; 256],
}

impl Default for Name {
    fn default() -> Self {
        Self {
            next: 0,
            index: 0,
            length: 0,
            units: [0; 256],
        }
    }
}

impl Name {
    fn is_dot(&self, returned: usize) -> io::Result<bool> {
        let length = self.length as usize;
        if self.next != 0
            || length == 0
            || !length.is_multiple_of(2)
            || length > size_of_val(&self.units)
            || returned > size_of::<Self>()
            || std::mem::offset_of!(Self, units) + length > returned
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let dot = u16::from(b'.');
        let name = &self.units[..length / 2];
        Ok(name == [dot] || name == [dot, dot])
    }
}

#[cfg(test)]
mod tests;
