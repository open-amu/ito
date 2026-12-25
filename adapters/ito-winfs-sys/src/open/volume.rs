//! A drive letter can name a mapped share or a directory alias. Anchor
//! traversal only after the opened handle proves it is a local volume root.

use std::{fs::File, io, os::windows::io::AsRawHandle};

use windows_sys::{
    Wdk::{
        Storage::FileSystem::{FileFsDeviceInformation, NtQueryVolumeInformationFile},
        System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE},
    },
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA},
        Storage::FileSystem::{
            FILE_DEVICE_DISK, FILE_NAME_INFO, FileNameInfo, GetFileInformationByHandleEx,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::{Kind, cloud::check_local, native, require_directory};
use crate::nt_error;

/// Pin the root of a local disk by ASCII drive letter. The caller owns
/// one synchronous, non-inheritable handle and drops it after traversal.
pub fn volume_root(drive: u8) -> io::Result<File> {
    if !drive.is_ascii_alphabetic() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: Only the checked drive letter varies in this absolute NT
    // name. The handle stays live through both synchronous queries.
    let mut name = *br"\??\X:\";
    name[4] = drive.to_ascii_uppercase();
    let file = native::open(
        None,
        &mut name.map(u16::from),
        native::Request::Child(Kind::Directory),
    )?;
    check_disk(&file)?;
    check_root(&file)?;
    require_directory(&file)?;
    check_local(&file)?;
    Ok(file)
}

fn check_disk(file: &File) -> io::Result<()> {
    let mut info = FILE_FS_DEVICE_INFORMATION::default();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: volume_root just opened a synchronous file. The fixed-size
    // output matches FileFsDeviceInformation and outlives the call.
    #[expect(unsafe_code, reason = "reject remote devices by handle")]
    let result = unsafe {
        NtQueryVolumeInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&raw mut info).cast(),
            size_of::<FILE_FS_DEVICE_INFORMATION>() as u32,
            FileFsDeviceInformation,
        )
    };
    if result < 0 {
        return Err(nt_error(result));
    }
    validate_disk(&info, status.Information)
}

fn validate_disk(info: &FILE_FS_DEVICE_INFORMATION, returned: usize) -> io::Result<()> {
    if returned != size_of::<FILE_FS_DEVICE_INFORMATION>()
        || info.DeviceType != FILE_DEVICE_DISK
        || info.Characteristics & FILE_REMOTE_DEVICE != 0
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(())
}

fn check_root(file: &File) -> io::Result<()> {
    let mut info = FILE_NAME_INFO::default();
    // SAFETY: A volume root's name is one UTF-16 backslash. Space for the
    // first code unit is part of FILE_NAME_INFO. Longer names are rejected.
    #[expect(
        unsafe_code,
        reason = "reject drive letters resolving to a subdirectory"
    )]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileNameInfo,
            (&raw mut info).cast(),
            size_of::<FILE_NAME_INFO>() as u32,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER)
        ) {
            return Err(error);
        }
    } else if info.FileNameLength == 2 && info.FileName[0] == u16::from(b'\\') {
        return Ok(());
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

#[cfg(test)]
mod tests;
