//! Use independently opened handles to catch accidental lock sharing.

use std::{
    fs::{self, TryLockError},
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::Path,
};
use windows_sys::Win32::{
    Foundation::ERROR_LOCK_VIOLATION,
    Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
};

use super::*;

const PIN: u64 = 1 << 62;

fn open_directory(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[test]
fn the_upper_file_id_bits_and_upper_volume_serial_bits_survive_decoding() -> io::Result<()> {
    let mut id = FILE_ID_INFO::default();
    assert_eq!(
        decode(id).expect_err("zero volume").kind(),
        io::ErrorKind::Unsupported
    );
    id.VolumeSerialNumber = 1 << 63;
    id.FileId.Identifier[15] = 0x80;
    id.FileId.Identifier[0] = 1;
    assert_eq!(decode(id)?, (1 << 63, (1 << 127) | 1));
    Ok(())
}

#[test]
fn reopening_and_linking_preserve_identity_but_a_second_link_revokes_use() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = open_directory(scratch.path())?;
    let path = scratch.path().join("item");
    let alias = scratch.path().join("alias");
    let file = File::create_new(&path)?;
    check_kind(&root, true)?;
    check_kind(&file, false)?;
    assert!(check_kind(&root, false).is_err());
    assert!(check_kind(&file, true).is_err());
    let id = identity(&file)?;
    assert_eq!(identity(&root)?.0, id.0);
    assert_ne!(identity(&root)?.1, id.1);
    assert_eq!(identity(&File::open(&path)?)?, id);
    fs::hard_link(&path, &alias)?;
    assert_eq!(identity(&File::open(&alias)?)?, id);
    assert_eq!(
        check_kind(&file, false).expect_err("hard link").kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::remove_file(alias)?;
    check_kind(&file, false)
}

#[test]
fn the_case_flag_is_read_from_the_directory_and_cannot_authorize_a_file() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let directory = open_directory(scratch.path())?;
    let file = File::create_new(scratch.path().join("name"))?;
    assert_eq!(
        case_sensitive(&directory)?,
        !scratch.path().join("NAME").try_exists()?
    );
    assert_eq!(
        case_sensitive(&file).expect_err("regular file").kind(),
        io::ErrorKind::NotADirectory
    );
    Ok(())
}

#[test]
fn a_junction_cannot_substitute_for_a_directory_or_a_file() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    fs::create_dir(scratch.path().join("parent"))?;
    let status = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j", "alias", "parent"])
        .current_dir(scratch.path())
        .output()?;
    assert!(status.status.success(), "junction fixture failed");
    let link = open_directory(&scratch.path().join("alias"))?;
    assert_eq!(
        check_kind(&link, true).expect_err("junction").kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(check_kind(&link, false).is_err());
    assert!(case_sensitive(&link).is_err());
    Ok(())
}

#[test]
fn a_shared_pin_conflicts_with_whole_file_locks_but_allows_data_writes() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("payload");
    let mut writer = File::create_new(&path)?;
    let reader = File::open(&path)?;
    let other = File::open(&path)?;
    lock(&writer, PIN, false)?;
    lock(&reader, PIN, false)?;
    writer.write_all(b"data")?;
    assert_eq!(fs::read(&path)?, b"data");
    assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
    drop(writer);
    assert_eq!(
        lock(&other, PIN, true).expect_err("reader").raw_os_error(),
        Some(ERROR_LOCK_VIOLATION as i32)
    );
    drop(reader);
    other.try_lock().expect("released");
    assert_eq!(
        lock(&File::open(&path)?, PIN, false)
            .expect_err("whole file")
            .raw_os_error(),
        Some(ERROR_LOCK_VIOLATION as i32)
    );
    Ok(())
}

#[test]
fn writer_exclusion_and_drain_use_distinct_bytes_even_above_four_gib() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("lease");
    let first = File::create_new(&path)?;
    let second = File::open(&path)?;
    assert_eq!(
        verify_exclusion(&File::open(&path)?)
            .expect_err("no conflict")
            .kind(),
        io::ErrorKind::Unsupported
    );
    lock(&first, PIN, false)?;
    lock(&first, PIN + 1, true)?;
    lock(&second, PIN, false)?;
    lock(&second, 0, true)?;
    verify_exclusion(&first)?;
    assert_eq!(
        lock(&second, PIN + 1, true)
            .expect_err("writer")
            .raw_os_error(),
        Some(ERROR_LOCK_VIOLATION as i32)
    );
    assert_eq!(
        lock(&second, u64::MAX, true).expect_err("overflow").kind(),
        io::ErrorKind::InvalidInput
    );
    drop(first);
    lock(&second, PIN + 1, true)
}

#[test]
fn the_known_folder_remains_available_after_releasing_each_shell_buffer() -> io::Result<()> {
    let first = local_app_data()?;
    assert!(first.is_absolute());
    assert!(first.is_dir());
    assert!(local_app_data()? == first);
    Ok(())
}
