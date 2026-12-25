//! An NTFS label from a network redirector cannot establish local durability.

use std::{fs::File, io, os::windows::io::AsRawHandle, ptr::null_mut};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_NAME_OPENED, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, VOLUME_NAME_GUID,
};

/// Restrict production directory publication to local NTFS until other
/// filesystems have their own flush evidence. Keep the borrowed handle
/// pinned through publication. An error grants no permission to proceed.
pub fn check_ntfs(directory: &File) -> io::Result<()> {
    // SAFETY: The handle is retained through the synchronous queries.
    crate::handles::check_kind(directory, true)?;
    verify(directory, "NTFS")
}

pub(super) fn verify(directory: &File, expected: &str) -> io::Result<()> {
    require_local_volume(directory, &mut [0; 512])?;
    let mut name = [u16::MAX; 32];
    // SAFETY: The File pins the handle and the caller supplies the entire
    // writable name buffer in WCHARs. All unused outputs are optional.
    #[expect(
        unsafe_code,
        reason = "identify the file system on the exact handle being tested"
    )]
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            directory.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    verify_name(&name, expected)
}

fn verify_name(name: &[u16], expected: &str) -> io::Result<()> {
    let end = name
        .iter()
        .position(|&c| c == 0)
        .ok_or(io::ErrorKind::InvalidData)?;
    let actual = String::from_utf16(&name[..end]).map_err(|_| io::ErrorKind::InvalidData)?;
    if !matches!(expected, "NTFS" | "ReFS") || !actual.eq_ignore_ascii_case(expected) {
        return Err(io::Error::other("unexpected volume file system"));
    }
    Ok(())
}

fn require_local_volume(directory: &File, path: &mut [u16]) -> io::Result<()> {
    // SAFETY: The borrowed handle and stack buffer live through the call.
    // The capacity counts WCHARs. A larger required size is never read back.
    #[expect(
        unsafe_code,
        reason = "require a local volume GUID on the open directory"
    )]
    let len = unsafe {
        GetFinalPathNameByHandleW(
            directory.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            VOLUME_NAME_GUID | FILE_NAME_OPENED,
        )
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let prefix: Vec<_> = r"\\?\Volume{".encode_utf16().collect();
    if len >= path.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if !path[..len].starts_with(&prefix) {
        return Err(io::Error::other("missing local volume identifier"));
    }
    Ok(())
}

#[test]
fn a_required_path_length_is_never_read_as_a_returned_path() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let directory = super::tests::open(scratch.path(), super::tests::FLUSH_ACCESS)?;
    let error = require_local_volume(&directory, &mut [0; 1]).expect_err("short path buffer");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    require_local_volume(&directory, &mut [0; 512])
}

#[test]
fn only_a_complete_matching_supported_volume_name_is_accepted() -> io::Result<()> {
    let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
    verify_name(&wide("NTFS\0"), "NTFS")?;
    verify_name(&wide("REFS\0"), "ReFS")?;
    assert!(verify_name(&wide("NTFS\0"), "ReFS").is_err());
    assert!(verify_name(&wide("NTFS"), "NTFS").is_err());
    assert!(verify_name(&wide("NTFSX\0"), "NTFS").is_err());
    assert!(verify_name(&wide("FAT32\0"), "FAT32").is_err());
    assert!(verify_name(&[0xd800, 0], "NTFS").is_err());
    Ok(())
}
