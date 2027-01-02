//! Reopen the pinned directory itself. A scan gets its own synchronous
//! cursor, unaffected by a caller's existing enumeration or async mode.

use std::{
    ffi::OsString,
    fs::File,
    io,
    mem::offset_of,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    ptr::{null, null_mut},
};

use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_ID_EXTD_DIR_INFORMATION, FileIdExtdDirectoryInformation, NtQueryDirectoryFile,
    },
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
    Ok(entries(directory)?.next().transpose()?.is_none())
}

/// Return one long name and full file number per step, including names
/// that cannot be represented by Unicode. The iterator owns one independent
/// synchronous handle until EOF, failure or drop. The caller limits the
/// number of steps and must verify any candidate under the pinned parent.
pub fn entries(directory: &File) -> io::Result<impl Iterator<Item = io::Result<(OsString, u128)>>> {
    let mut scan = Some(reopen(directory, Request::Child(Kind::Directory))?);
    let mut restart = true;
    let mut dots_left = 2;
    Ok(std::iter::from_fn(move || {
        let result = next_entry(scan.as_ref()?, &mut restart, &mut dots_left).transpose();
        if !matches!(result, Some(Ok(_))) {
            scan = None;
        }
        result
    }))
}

fn next_entry(
    scan: &File,
    restart: &mut bool,
    dots_left: &mut u8,
) -> io::Result<Option<(OsString, u128)>> {
    loop {
        let mut entry = Name::default();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: The independent synchronous scan cannot leave pending I/O.
        // Name has the FILE_ID_EXTD_DIR_INFORMATION prefix and room for one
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
                FileIdExtdDirectoryInformation,
                true,
                null(),
                std::mem::take(restart),
            )
        };
        if result == STATUS_NO_MORE_FILES {
            return Ok(None);
        }
        if result < 0 {
            return Err(nt_error(result));
        }
        if entry.is_dot(status.Information)? {
            *dots_left = dots_left.checked_sub(1).ok_or(io::ErrorKind::InvalidData)?;
            continue;
        }
        let name = OsString::from_wide(entry.units());
        return Ok(Some((name, u128::from_le_bytes(entry.inode))));
    }
}

// The native struct declares only the first unit of the trailing name.
// Avoid projecting a slice beyond that field by reserving the whole name.
#[repr(C, align(8))]
struct Name {
    next: u32,
    _index: u32,
    _times_and_sizes: [i64; 6],
    _attributes: u32,
    length: u32,
    _extra: u32,
    _tag: u32,
    inode: [u8; 16],
    units: [u16; 255],
}

const _: () = {
    type Native = FILE_ID_EXTD_DIR_INFORMATION;
    assert!(offset_of!(Name, next) == offset_of!(Native, NextEntryOffset));
    assert!(offset_of!(Name, length) == offset_of!(Native, FileNameLength));
    assert!(offset_of!(Name, inode) == offset_of!(Native, FileId));
    assert!(offset_of!(Name, units) == offset_of!(Native, FileName));
};

impl Default for Name {
    fn default() -> Self {
        Self {
            next: 0,
            _index: 0,
            _times_and_sizes: [0; 6],
            _attributes: 0,
            length: 0,
            _extra: 0,
            _tag: 0,
            inode: [0; 16],
            units: [0; 255],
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
            || offset_of!(Self, units) + length > returned
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let dot = u16::from(b'.');
        let name = self.units();
        Ok(name == [dot] || name == [dot, dot])
    }

    fn units(&self) -> &[u16] {
        &self.units[..self.length as usize / 2]
    }
}

#[cfg(test)]
mod tests;
