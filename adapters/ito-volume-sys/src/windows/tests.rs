//! Only a verified filesystem with the full serial may identify a root.

use std::os::windows::fs::OpenOptionsExt;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

use super::*;
use crate::volume_id;

const BOTH: u32 = FILE_NAMED_STREAMS | FILE_PERSISTENT_ACLS;

fn decode(name: &str, flags: u32) -> io::Result<Filesystem> {
    Filesystem::decode(&name.encode_utf16().collect::<Vec<_>>(), flags)
}

#[test]
fn the_serial_keeps_all_eight_bytes_and_leaves_the_remaining_bytes_zero() -> io::Result<()> {
    let ntfs = decode("NTFS\0", BOTH | 1)?;
    let id = ntfs.admit(0x0102_0304_0506_0708)?;
    assert_eq!(id.uuid(), [1, 2, 3, 4, 5, 6, 7, 8, 1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(id.subvolume(), None);
    assert_eq!(
        ntfs.admit(0).expect_err("zero").kind(),
        io::ErrorKind::Unsupported
    );
    Ok(())
}

#[test]
fn the_reserved_refs_tag_cannot_authorize_a_volume() -> io::Result<()> {
    let refs = decode("ReFS\0", BOTH)?;
    assert_eq!(refs.encode(1)?.uuid()[8], 2);
    assert_eq!(
        refs.admit(1).expect_err("unverified").kind(),
        io::ErrorKind::Unsupported
    );
    Ok(())
}

#[test]
fn missing_capabilities_or_an_incomplete_filesystem_name_deny_registration() {
    for flags in [0, FILE_NAMED_STREAMS, FILE_PERSISTENT_ACLS] {
        assert!(decode("NTFS\0", flags).is_err());
    }
    for name in ["", "NTFS", "NTFSx\0", "\0", "exFAT\0"] {
        assert!(decode(name, BOTH).is_err());
    }
}

#[test]
fn sibling_directories_share_the_volume_and_both_handles_remain_usable() -> io::Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let mut options = File::options();
    options.read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let left = options.open(first.path())?;
    let right = options.open(second.path())?;
    let id = volume_id(&left)?;
    assert_eq!(id.uuid()[8], 1);
    assert_eq!(volume_id(&right)?, id);
    assert_eq!(volume_id(&left)?, id);
    let file = File::create_new(first.path().join("payload"))?;
    assert_eq!(
        volume_id(&file).expect_err("file").kind(),
        io::ErrorKind::NotADirectory
    );
    Ok(())
}
