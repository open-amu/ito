//! Only a single-link file can be isolated or marked for removal. Both
//! operations retain the checked object even when a name changes hands.

use std::{ffi::OsStr, fs::File, io, mem::offset_of, os::windows::io::AsRawHandle};

use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_ACCESS_INFORMATION, FILE_RENAME_INFORMATION, FileAccessInformation,
        FileRenameInformation, NtQueryInformationFile, NtSetInformationFile,
    },
    Win32::{
        Foundation::{HANDLE, STATUS_SUCCESS},
        Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::{MAX_COMPONENT_UNITS, component, native, require_directory};
use crate::{handles::check_kind, nt_error};

/// Pin one existing file for a caller's independent identity and stamp
/// checks. The handle denies sharing and cannot read or write payload data.
/// Dropping it releases the reservation without requesting deletion.
pub fn deletion(parent: &File, name: &OsStr) -> io::Result<File> {
    pin(parent, name, native::Request::Deletion)
}

/// Retain one exclusive staging handle across final readback and rename.
/// The handle can read payload data but cannot write it. Drop to release
/// the pin, including when the caller withdraws publication.
pub fn publication(parent: &File, name: &OsStr) -> io::Result<File> {
    pin(parent, name, native::Request::Publication)
}

fn pin(parent: &File, name: &OsStr, request: native::Request) -> io::Result<File> {
    let mut name = component(name)?;
    require_directory(parent)?;
    let file = native::open(Some(parent), &mut name, request)?;
    check_kind(&file, false)?;
    Ok(file)
}

// Distinguish our own DELETE access from a sharing conflict on a normal
// stamp read. Asking for an access mask grants no new rights.
pub(super) fn has_delete_access(file: &File) -> io::Result<bool> {
    let mut mask = FILE_ACCESS_INFORMATION::default();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The borrowed handle and both outputs outlive the synchronous
    // access query. FileAccessInformation writes one fixed-size mask.
    #[expect(unsafe_code, reason = "query granted rights on the exact stamp owner")]
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&raw mut mask).cast(),
            size_of::<FILE_ACCESS_INFORMATION>() as u32,
            FileAccessInformation,
        )
    };
    if result != STATUS_SUCCESS {
        return Err(nt_error(result));
    }
    Ok(mask.AccessFlags & DELETE != 0)
}

// The WDK type declares only the first unit of a variable-length field.
// Reserve one complete validated component without indexing past that unit.
#[repr(C)]
struct Rename {
    flags: u32,
    root: HANDLE,
    length: u32,
    units: [u16; MAX_COMPONENT_UNITS],
    // The WDK requires sizeof(FILE_RENAME_INFORMATION) plus the whole
    // name, even though the native structure includes one unit and padding.
    tail: u32,
}

const _: () = {
    type Native = FILE_RENAME_INFORMATION;
    assert!(offset_of!(Rename, flags) == offset_of!(Native, Anonymous));
    assert!(offset_of!(Rename, root) == offset_of!(Native, RootDirectory));
    assert!(offset_of!(Rename, length) == offset_of!(Native, FileNameLength));
    assert!(offset_of!(Rename, units) == offset_of!(Native, FileName));
    assert!(size_of::<Rename>() >= size_of::<Native>() + size_of::<[u16; MAX_COMPONENT_UNITS]>());
};

/// Rename the held file relative to a pinned destination directory on the
/// same volume. Existing names are never replaced. The caller keeps the
/// handle for inspection and must flush the affected directories.
pub fn isolate(file: &File, parent: &File, name: &OsStr) -> io::Result<()> {
    let name = component(name)?;
    require_directory(parent)?;
    check_kind(file, false)?;
    let mut rename = Rename {
        flags: 0,
        root: parent.as_raw_handle(),
        length: size_of_val(name.as_slice()) as u32,
        units: [0; MAX_COMPONENT_UNITS],
        tail: 0,
    };
    rename.units[..name.len()].copy_from_slice(&name);
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The caller pins both handles through this synchronous set.
    // Rename matches FILE_RENAME_INFORMATION and holds all validated units.
    // Zero flags leave ReplaceIfExists false, including on a concurrent create.
    #[expect(
        unsafe_code,
        reason = "rename from the held handle to one pinned child"
    )]
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&raw const rename).cast(),
            size_of::<Rename>() as u32,
            FileRenameInformation,
        )
    };
    if result != STATUS_SUCCESS {
        return Err(nt_error(result));
    }
    Ok(())
}

/// Mark the verified file for deletion on final close. The caller closes
/// its handle and must establish absence separately before reporting success.
pub fn erase(file: &File) -> io::Result<()> {
    check_kind(file, false)?;
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: FileDispositionInfo consumes exactly this structure during
    // the synchronous call. The caller retains the same live handle.
    #[expect(unsafe_code, reason = "mark the held file without reopening any name")]
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
