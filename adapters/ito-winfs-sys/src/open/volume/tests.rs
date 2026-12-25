//! The same checks reject subst targets, remote disks and truncated device data.

use super::*;
use std::os::windows::fs::OpenOptionsExt;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

#[test]
fn a_subdirectory_cannot_stand_in_for_the_drive_root() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(scratch.path())?;
    assert_eq!(
        check_root(&file).expect_err("subdirectory").kind(),
        io::ErrorKind::PermissionDenied
    );
    drop(file);
    scratch.close()
}

#[test]
fn remote_and_incomplete_device_information_fail_closed() {
    let mut info = FILE_FS_DEVICE_INFORMATION {
        DeviceType: FILE_DEVICE_DISK,
        Characteristics: 0,
    };
    let length = size_of_val(&info);
    assert!(validate_disk(&info, length).is_ok());
    assert!(validate_disk(&info, length - 1).is_err());
    info.Characteristics = FILE_REMOTE_DEVICE;
    assert!(validate_disk(&info, length).is_err());
    info.Characteristics = 0;
    info.DeviceType = 0;
    assert!(validate_disk(&info, length).is_err());
}
