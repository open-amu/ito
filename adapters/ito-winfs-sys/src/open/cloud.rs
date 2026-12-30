//! Ask about the containing sync root even before a new directory acquires
//! placeholder attributes. A query on each reopen can leak process handles.

use std::{fs::File, io, os::windows::io::AsRawHandle, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{
        ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT, ERROR_INVALID_FUNCTION, ERROR_NOT_A_CLOUD_FILE, S_OK,
    },
    Storage::{
        CloudFilters::{
            CF_PLACEHOLDER_STATE_NO_STATES, CF_PLATFORM_INFO, CF_SYNC_ROOT_BASIC_INFO,
            CF_SYNC_ROOT_INFO_BASIC, CfGetPlaceholderStateFromFileInfo, CfGetPlatformInfo,
            CfGetSyncRootInfoByHandle,
        },
        FileSystem::FileAttributeTagInfo,
    },
};

use crate::handles::attribute_tag;

#[cfg(test)]
thread_local! {
    pub(super) static PROBES: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}

/// Reject a pinned directory inside a sync root, even without a cloud tag.
/// Check an existing directory at admission. For creation, check the
/// pinned parent first so refusal cannot leave a child behind.
/// Routine path checks still reject every reparse point.
/// This synchronous query only borrows the caller's handle.
pub fn check_local_directory(file: &File) -> io::Result<()> {
    super::require_directory(file)?;
    #[cfg(test)]
    PROBES.set(PROBES.get() + 1);
    let mut info = CF_SYNC_ROOT_BASIC_INFO::default();
    // SAFETY: The file is borrowed for one synchronous query. The output
    // buffer matches BASIC and no pointer is retained by the cloud API.
    #[expect(
        unsafe_code,
        reason = "detect sync roots before placeholder conversion"
    )]
    let result = unsafe {
        CfGetSyncRootInfoByHandle(
            file.as_raw_handle(),
            CF_SYNC_ROOT_INFO_BASIC,
            (&raw mut info).cast(),
            size_of::<CF_SYNC_ROOT_BASIC_INFO>() as u32,
            null_mut(),
        )
    };
    resolve_probe(result, || check_state(file))
}

fn resolve_probe(result: i32, check: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    match result {
        hr if hr >= 0 => Err(io::ErrorKind::PermissionDenied.into()),
        ABSENT | LOCAL => Ok(()),
        // On an ordinary local NTFS directory the filter can return
        // ERROR_INVALID_FUNCTION even with the cloud platform running.
        // Require independent platform and state checks on this handle.
        NO_FUNCTION => check(),
        hr if (hr as u32) >> 16 == 0x8007 => Err(io::Error::from_raw_os_error(hr & 0xffff)),
        hr => Err(io::Error::from_raw_os_error(hr)),
    }
}

const fn hresult(code: u32) -> i32 {
    (0x8007_0000 | code) as i32
}

const ABSENT: i32 = hresult(ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT);
const LOCAL: i32 = hresult(ERROR_NOT_A_CLOUD_FILE);
const NO_FUNCTION: i32 = hresult(ERROR_INVALID_FUNCTION);

fn check_state(file: &File) -> io::Result<()> {
    let info = attribute_tag(file)?;
    let mut platform = CF_PLATFORM_INFO::default();
    // SAFETY: attribute_tag returned a complete FileAttributeTagInfo
    // structure and rejected reparse points. Both fixed-size values are
    // live throughout these calls and the platform retains neither.
    #[expect(
        unsafe_code,
        reason = "require a working platform and an unmarked directory"
    )]
    let (status, placeholder_state) = unsafe {
        (
            CfGetPlatformInfo(&mut platform),
            CfGetPlaceholderStateFromFileInfo((&raw const info).cast(), FileAttributeTagInfo),
        )
    };
    validate_state(status, platform.BuildNumber, placeholder_state)
}

fn validate_state(status: i32, build: u32, placeholder_state: u32) -> io::Result<()> {
    if status != S_OK || build == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    if placeholder_state != CF_PLACEHOLDER_STATE_NO_STATES {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
