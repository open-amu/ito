//! Exercise the directory access mask independently of file data durability.

use super::*;
use std::{env, fs, os::windows::fs::OpenOptionsExt, path::Path};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        SYNCHRONIZE,
    },
};

mod token;

pub(super) const FLUSH_ACCESS: u32 = FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | SYNCHRONIZE;

pub(super) fn open(path: &Path, mask: u32) -> io::Result<File> {
    File::options()
        .access_mode(mask)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[test]
fn flush_after_creating_a_file_and_subdirectory() -> io::Result<()> {
    let parent = env::var_os("ITO_FLUSH_PARENT");
    let expected = env::var_os("ITO_FLUSH_VOLUME");
    let (parent, expected) = match (parent, expected) {
        (None, None) => return exercise(tempfile::tempdir()?, None),
        (Some(path), Some(name)) => (path, name),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    token::require_ordinary_user()?;
    let parent = Path::new(&parent);
    let expected = expected.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let root = open(parent, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
    volume::verify(&root, expected)?;
    exercise(tempfile::tempdir_in(parent)?, Some(expected))
}

fn exercise(scratch: tempfile::TempDir, expected: Option<&str>) -> io::Result<()> {
    let file = File::create_new(scratch.path().join("payload"))?;
    file.sync_all()?;
    drop(file);
    let directory = open(scratch.path(), FLUSH_ACCESS)?;
    if let Some(name) = expected {
        volume::verify(&directory, name)?;
    }
    flush_directory(&directory)?;
    fs::create_dir(scratch.path().join("child"))?;
    flush_directory(&directory)?;
    drop(directory);
    scratch.close()?;
    if let Some(name) = expected {
        println!("ITO_DIRECTORY_FLUSH_OK {name}");
    }
    Ok(())
}

#[test]
fn repeated_flushes_leave_each_handle_for_its_owner_to_close() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let directory = open(scratch.path(), FLUSH_ACCESS)?;
    let other = directory.try_clone()?;
    flush_directory(&directory)?;
    flush_directory(&directory)?;
    drop(directory);
    flush_directory(&other)?;
    drop(other);
    scratch.close()
}

#[test]
fn a_regular_file_cannot_stand_in_for_its_directory() -> io::Result<()> {
    let file = tempfile::tempfile()?;
    assert_eq!(
        flush_directory(&file).expect_err("file").kind(),
        io::ErrorKind::NotADirectory
    );
    file.sync_all()
}

#[test]
fn a_junction_cannot_certify_its_target_directory() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    fs::create_dir(scratch.path().join("target"))?;
    // Directory junctions exercise the reparse check without symlink privileges.
    let result = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j", "link", "target"])
        .current_dir(scratch.path())
        .output()?;
    assert!(result.status.success(), "junction fixture failed");
    let junction = open(&scratch.path().join("link"), FLUSH_ACCESS)?;
    assert_eq!(
        flush_directory(&junction).expect_err("junction").kind(),
        io::ErrorKind::PermissionDenied
    );
    drop(junction);
    scratch.close()
}

#[test]
fn a_handle_without_write_access_cannot_report_a_flush() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let directory = open(scratch.path(), SYNCHRONIZE)?;
    let error = flush_directory(&directory).expect_err("insufficient access");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}

#[test]
fn an_invalid_handle_preserves_the_system_error() {
    assert_eq!(
        flush(INVALID_HANDLE_VALUE)
            .expect_err("invalid handle")
            .raw_os_error(),
        Some(ERROR_INVALID_HANDLE as i32)
    );
}
