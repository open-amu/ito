//! Exercise write-through publication on disk, including refusal before a
//! malformed spelling could cause Windows to rename another file.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::Write,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::*;
use crate::{
    flush_directory,
    handles::identity,
    open::{Kind, child, flush_handle},
};

fn private_parent(scratch: &Path) -> io::Result<File> {
    let parent = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(scratch)?;
    child(&parent, "private".as_ref(), Kind::CreateDirectory)
}

fn staged(parent: &File, name: &str, bytes: &[u8]) -> io::Result<(u64, u128)> {
    let mut file = child(parent, name.as_ref(), Kind::CreateFile)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    identity(&file)
}

#[test]
fn publication_moves_the_synced_object_and_repeating_it_finds_no_source() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = private_parent(temp.path())?;
    let path = temp.path().join("private").canonicalize()?;
    let original = staged(&parent, "staging", b"snapshot")?;
    let source = path.join("staging");
    let destination = path.join("保存 🗂.bak");
    move_write_through(&source, &destination)?;
    flush_directory(&flush_handle(&parent)?)?;
    assert!(!source.try_exists()?);
    assert_eq!(identity(&File::open(&destination)?)?, original);
    assert_eq!(fs::read(&destination)?, b"snapshot");
    let other = path.join("another.bak");
    assert_eq!(
        move_write_through(&source, &other)
            .expect_err("missing source")
            .kind(),
        io::ErrorKind::NotFound
    );
    assert!(!other.try_exists()?);
    drop(parent);
    temp.close()
}

#[test]
fn an_existing_backup_and_the_losing_source_both_keep_their_contents() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = private_parent(temp.path())?;
    let path = temp.path().join("private");
    let source = path.join("staging");
    let destination = path.join("backup");
    let old = staged(&parent, "backup", b"old")?;
    let new = staged(&parent, "staging", b"new")?;
    assert_eq!(
        move_write_through(&source, &destination)
            .expect_err("no replacement")
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(identity(&File::open(&source)?)?, new);
    assert_eq!(identity(&File::open(&destination)?)?, old);
    assert_eq!(fs::read(&source)?, b"new");
    assert_eq!(fs::read(&destination)?, b"old");
    drop(parent);
    temp.close()
}

#[test]
fn invalid_paths_and_different_directories_fail_before_moving_a_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = private_parent(temp.path())?;
    let path = temp.path().join("private");
    let source = path.join("staging");
    let candidate = path.join("backup");
    staged(&parent, "staging", b"untouched")?;
    for (from, to) in [
        (source.clone(), temp.path().join("backup")),
        (source.clone(), path.join("backup\0suffix")),
        (path.join("staging\0suffix"), candidate.clone()),
        (source.clone(), path.join("backup.")),
        (source.clone(), path.join("backup ")),
        (source.clone(), path.join("backup:stream")),
        (source.clone(), path.join("STAGING")),
        (source.clone(), source.clone()),
    ] {
        let error = move_write_through(&from, &to).expect_err("invalid spelling");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!error.to_string().contains("staging"));
        assert_eq!(fs::read(&source)?, b"untouched");
        assert!(!candidate.try_exists()?);
        assert!(!temp.path().join("backup").try_exists()?);
    }
    drop(parent);
    temp.close()
}

#[test]
fn ambiguous_or_nonlocal_spellings_never_reach_the_vfs() {
    for invalid in [
        "",
        "relative",
        r"C:relative",
        r"\relative",
        r"C:\",
        r"\\server\share\db",
        r"\\.\C:\db",
        r"\\?\UNC\server\share\db",
        r"C:\folder\..\db",
        r"C:\.\db",
        r"C:\\db",
        r"C:\db\",
        r"C:\folder.\db",
        r"\\?\C:\folder/db",
        r"C:\db:stream",
        r"C:\db?",
        "C:\\db\0suffix",
        r"C:\NUL",
        r"C:\AUX.db",
        r"C:\LPT².txt",
        r"C:\com0 .bak",
        r"C:\ConIn$",
    ] {
        assert_eq!(
            check_path(Path::new(invalid))
                .expect_err("invalid path")
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let mut invalid = OsString::from(r"C:\");
    invalid.push(OsString::from_wide(&[0xd800]));
    assert!(check_path(Path::new(&invalid)).is_err());
    for valid in [
        r"C:\COM10.db",
        r"C:\.stage",
        "C:/folder/name",
        r"\\?\C:\dir\file",
    ] {
        check_path(Path::new(valid)).expect("valid local path");
    }
}

#[test]
fn the_utf16_limit_excludes_the_verbatim_prefix_and_terminator() -> io::Result<()> {
    let exact = format!(r"C:\p\{}🗂", "x".repeat(MAX_UNITS - 7));
    for prefix in ["", VERBATIM] {
        let path = format!("{prefix}{exact}");
        let units = terminated(Path::new(&path))?;
        let length = MAX_UNITS + prefix.len();
        assert!(units[..length].iter().copied().eq(path.encode_utf16()));
        assert_eq!(units[length], 0);
        let long = format!("{path}x");
        assert_eq!(
            check_path(Path::new(&long))
                .expect_err("too long")
                .raw_os_error(),
            Some(ERROR_FILENAME_EXCED_RANGE as i32)
        );
    }
    assert!(check_path(Path::new(&format!(r"C:\{}", "x".repeat(256)))).is_err());
    Ok(())
}
