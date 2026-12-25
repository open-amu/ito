//! Identity, type and lock checks use the same borrowed handle as the I/O.
//! Closing that handle releases its lock without any remembered path.

use std::{fs::File, io, os::windows::io::AsRawHandle};
use windows_sys::Win32::{
    Foundation::{ERROR_DELETE_PENDING, ERROR_LOCK_VIOLATION},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
        FILE_CASE_SENSITIVE_INFO, FILE_ID_INFO, FILE_STANDARD_INFO, FILE_TYPE_DISK,
        FileAttributeTagInfo, FileCaseSensitiveInfo, FileIdInfo, FileStandardInfo,
        GetFileInformationByHandleEx, GetFileType, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    },
    System::{
        IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0},
        SystemServices::FILE_CS_FLAG_CASE_SENSITIVE_DIR,
    },
};

/// Return the full volume serial and file ID while the caller keeps the
/// object open. Do not treat either value alone as proof of ownership.
pub fn identity(file: &File) -> io::Result<(u64, u128)> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: The caller pins the file for this synchronous query.
    // FileIdInfo writes one FILE_ID_INFO and retains no pointer.
    #[expect(unsafe_code, reason = "preserve the entire 128-bit file identifier")]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    decode(id)
}

fn decode(id: FILE_ID_INFO) -> io::Result<(u64, u128)> {
    if id.VolumeSerialNumber == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok((
        id.VolumeSerialNumber,
        u128::from_le_bytes(id.FileId.Identifier),
    ))
}

pub(crate) fn attributes(file: &File) -> io::Result<u32> {
    Ok(attribute_tag(file)?.FileAttributes)
}

pub(crate) fn attribute_tag(file: &File) -> io::Result<FILE_ATTRIBUTE_TAG_INFO> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: Both calls borrow the live file synchronously. FileAttributeTagInfo
    // receives exactly its aligned output structure and keeps no pointer.
    #[expect(unsafe_code, reason = "reject devices and all reparse points")]
    unsafe {
        if GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(info)
}

/// Require a directory or a single-link regular file. Open without
/// following reparse points and recheck before each use of a pinned file.
pub fn check_kind(file: &File, directory: bool) -> io::Result<()> {
    if (attributes(file)? & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: FileStandardInfo writes one FILE_STANDARD_INFO. The file
    // and writable structure live through this synchronous query.
    #[expect(
        unsafe_code,
        reason = "check the current link count on the open object"
    )]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.DeletePending {
        return Err(io::Error::from_raw_os_error(ERROR_DELETE_PENDING as i32));
    }
    if info.Directory != directory || (!directory && info.NumberOfLinks != 1) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// Read the directory's case flag for diagnostics. Name collision checks
/// must stay active regardless of this result.
pub fn case_sensitive(directory: &File) -> io::Result<bool> {
    if attributes(directory)? & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    // SAFETY: The caller retains the directory through the synchronous call.
    // FileCaseSensitiveInfo only writes its fixed-size output.
    #[expect(unsafe_code, reason = "query per-directory name matching semantics")]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0)
}

/// Lock one byte without waiting. Keep the handle open to retain the lock.
/// Close it to release the lock. Retry a conflict on a later turn.
pub fn lock(file: &File, offset: u64, exclusive: bool) -> io::Result<()> {
    if offset >= i64::MAX as u64 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut flags = LOCKFILE_FAIL_IMMEDIATELY;
    if exclusive {
        flags |= LOCKFILE_EXCLUSIVE_LOCK;
    }
    let mut position = OVERLAPPED {
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: offset as u32,
                OffsetHigh: (offset >> 32) as u32,
            },
        },
        ..Default::default()
    };
    // SAFETY: LOCKFILE_FAIL_IMMEDIATELY makes the lock synchronous even on
    // an overlapped file. The borrowed file and position outlive the call.
    #[expect(unsafe_code, reason = "lock a byte outside the data range")]
    if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut position) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Probe byte zero through an independent open. Only a competing lock
/// proves exclusion. Drop the probe immediately even on unexpected success.
pub fn verify_exclusion(probe: &File) -> io::Result<()> {
    // SAFETY: The caller retains the file through the synchronous lock request.
    match lock(probe, 0, false) {
        Err(error) if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) => Ok(()),
        _ => Err(io::ErrorKind::Unsupported.into()),
    }
}

mod folder;
pub use folder::local_app_data;
mod name;
pub use name::normalized_name;

#[cfg(test)]
mod tests;
