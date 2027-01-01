//! Exercise actual NT opens. A matching bug in the stamp writer and reader
//! must not be able to hide a stamp on the wrong object or stream.

mod deletion;
mod entries;
mod sparse;

#[cfg(feature = "windows-admin")]
mod short_name;

use std::{
    fs,
    io::{Read, Write},
    os::windows::fs::{FileExt, OpenOptionsExt},
    path::{Component, Path, Prefix},
};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::*;

fn pin(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[test]
fn the_drive_letter_opens_its_volume_root() -> io::Result<()> {
    let path = std::env::temp_dir();
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        panic!("missing drive prefix");
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        panic!("local drive expected");
    };
    let root = volume_root(letter.to_ascii_lowercase())?;
    assert!(root.metadata()?.is_dir());
    for invalid in [b'0', b':', b'\\', 0, 255] {
        assert_eq!(
            volume_root(invalid).expect_err("invalid letter").kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    Ok(())
}

#[test]
fn repeated_directory_walks_only_query_the_sync_root_at_admission() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let Some(Component::Prefix(prefix)) = scratch.path().components().next() else {
        panic!("missing drive prefix");
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        panic!("local drive expected");
    };
    let parent = pin(scratch.path())?;
    let name = OsStr::new("nested");
    // Count actual calls even on systems where the OS releases its handles.
    let before = cloud::PROBES.get();
    check_local_directory(&parent)?;
    let _admitted = child(&parent, name, Kind::CreateDirectory)?;
    for _ in 0..8 {
        drop(volume_root(letter)?);
        drop(child(&parent, name, Kind::Directory)?);
    }
    assert_eq!(cloud::PROBES.get() - before, 1);
    Ok(())
}

#[test]
fn an_empty_directory_is_rechecked_and_flushed_through_independent_handles() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    assert!(is_empty(&parent)?);
    assert!(!entry_exists(&parent, "nested".as_ref())?);
    let nested = child(&parent, "nested".as_ref(), Kind::CreateDirectory)?;
    crate::check_private(&nested)?;
    assert!(entry_exists(&parent, "nested".as_ref())?);
    assert!(!is_empty(&parent)?);
    assert!(is_empty(&nested)?);
    let flush = flush_handle(&parent)?;
    assert_eq!(
        crate::handles::identity(&flush)?,
        crate::handles::identity(&parent)?
    );
    crate::flush_directory(&flush)?;
    drop(flush);
    crate::flush_directory(&flush_handle(&parent)?)?;
    assert!(!is_empty(&parent)?);
    drop(nested);
    fs::remove_dir(scratch.path().join("nested"))?;
    assert!(is_empty(&parent)?);
    drop(parent);
    scratch.close()
}

#[test]
fn relative_opens_preserve_exclusive_creation_append_and_delete_sharing() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let name = OsStr::new("item");
    let mut first = child(&parent, name, Kind::CreateFile)?;
    crate::check_private(&first)?;
    first.write_all(b"first")?;
    assert!(child(&parent, name, Kind::CreateFile).is_err());
    assert!(child(&parent, name, Kind::Directory).is_err());
    let append = child(&parent, name, Kind::Append)?;
    let writer = child(&parent, name, Kind::Positioned)?;
    let mut reader = child(&parent, name, Kind::Read)?;
    for file in [&first, &append, &writer, &reader] {
        crate::handles::lock(file, 1 << 62, false)?;
    }
    assert_eq!(append.seek_write(b"second", 0)?, 6);
    append.sync_all()?;
    assert_eq!(writer.seek_write(b"F", 0)?, 1);
    assert!(reader.seek_write(b"overwrite", 0).is_err());
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    assert_eq!(bytes, b"Firstsecond");
    drop((first, append, writer));
    assert!(fs::remove_file(scratch.path().join(name)).is_err());
    drop(reader);
    fs::remove_file(scratch.path().join(name))?;
    drop(parent);
    scratch.close()
}

#[test]
fn a_pinned_audit_can_validate_the_stamp_but_cannot_read_the_payload() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let name = OsStr::new("payload");
    let mut owner = create_sparse_child(&parent, name)?;
    owner.write_all(b"data")?;
    create_stream(&owner, Stream::Artifact, b"stamp")?;
    let audit = child(&parent, name, Kind::Audit)?;
    crate::check_private(&audit)?;
    crate::handles::check_kind(&audit, false)?;
    assert_eq!(
        crate::handles::identity(&audit)?,
        crate::handles::identity(&owner)?
    );
    let mut bytes = [0; 5];
    read_stream(&audit, Stream::Artifact, &mut bytes)?;
    assert_eq!(&bytes, b"stamp");
    assert_eq!(
        audit
            .seek_read(&mut bytes, 0)
            .expect_err("metadata only")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(owner.seek_read(&mut bytes, 0)?, 4);
    assert_eq!(&bytes[..4], b"data");
    drop((owner, audit, parent));
    scratch.close()
}

#[test]
fn only_fixed_stamp_streams_are_created_exclusively_on_the_exact_object() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let file = child(&parent, "item".as_ref(), Kind::CreateFile)?;
    let directory = child(&parent, "nested".as_ref(), Kind::CreateDirectory)?;
    check_stream_absent(&parent, Stream::Artifact)?;
    check_stream_absent(&parent, Stream::Root)?;
    create_stream(&parent, Stream::Root, b"root")?;
    check_stream_absent(&parent, Stream::Artifact)?;
    assert_eq!(
        check_stream_absent(&parent, Stream::Root)
            .expect_err("existing root")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    for (name, object) in [("item", &file), ("nested", &directory)] {
        check_stream_absent(object, Stream::Artifact)?;
        create_stream(object, Stream::Artifact, name.as_bytes())?;
        assert!(create_stream(object, Stream::Artifact, b"overwrite").is_err());
        assert_eq!(
            check_stream_absent(object, Stream::Artifact)
                .expect_err("existing stamp")
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut bytes = vec![0; name.len()];
        read_stream(object, Stream::Artifact, &mut bytes)?;
        assert_eq!(bytes, name.as_bytes());
        assert!(read_stream(object, Stream::Artifact, &mut [0]).is_err());
        assert!(read_stream(object, Stream::Artifact, &mut [0; 10]).is_err());
        let path = scratch.path().join(format!("{name}:ito.artifact.v1:$DATA"));
        assert_eq!(fs::read(path)?, bytes);
    }
    let mut token = [0; 4];
    read_stream(&parent, Stream::Root, &mut token)?;
    assert_eq!(&token, b"root");
    assert_eq!(file.metadata()?.len(), 0);
    assert!(is_empty(&directory)?);
    drop((parent, directory, file));
    scratch.close()
}

#[test]
fn a_path_or_stream_cannot_be_used_as_one_child_name() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let directory = pin(scratch.path())?;
    for name in [
        "", ".", "..", "x.", "x ", "a/b", r"a\b", "x:stream", "x\0", "*", "?",
    ] {
        assert_eq!(
            child(&directory, name.as_ref(), Kind::CreateFile)
                .expect_err("bad name")
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(entry_exists(&directory, name.as_ref()).is_err());
    }
    let name = "🦀".repeat(128);
    assert_eq!(
        child(&directory, name.as_ref(), Kind::CreateFile)
            .expect_err("long name")
            .raw_os_error(),
        Some(ERROR_FILENAME_EXCED_RANGE as i32)
    );
    assert!(is_empty(&directory)?);
    drop(directory);
    scratch.close()
}

#[test]
fn a_junction_counts_as_an_entry_but_never_grants_access_to_its_target() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    fs::create_dir(scratch.path().join("target"))?;
    let result = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j", "link", "target"])
        .current_dir(scratch.path())
        .output()?;
    assert!(result.status.success(), "junction fixture failed");
    let parent = pin(scratch.path())?;
    let name = OsStr::new("link");
    assert!(entry_exists(&parent, name)?);
    assert_eq!(
        child(&parent, name, Kind::Directory)
            .expect_err("junction")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    let link = pin(&scratch.path().join(name))?;
    assert!(deletion(&parent, name).is_err());
    assert!(deletion(&link, "item".as_ref()).is_err());
    let item = OsStr::new("original");
    drop(child(&parent, item, Kind::CreateFile)?);
    let held = deletion(&parent, item)?;
    assert!(isolate(&held, &link, "item".as_ref()).is_err());
    drop(held);
    assert!(entry_exists(&parent, item)?);
    assert!(child(&link, "item".as_ref(), Kind::CreateFile).is_err());
    assert!(flush_handle(&link).is_err());
    assert!(is_empty(&link).is_err());
    assert!(entries(&link).is_err());
    assert!(create_stream(&link, Stream::Root, b"root").is_err());
    assert!(!scratch.path().join("target/item").exists());
    drop((link, parent));
    scratch.close()
}

#[test]
fn oversized_stamps_fail_before_creation_and_the_limit_round_trips() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let mut buffer = vec![0x35; 64 * 1024 + 1];
    assert!(create_stream(&parent, Stream::Artifact, &buffer).is_err());
    check_stream_absent(&parent, Stream::Artifact)?;
    create_stream(&parent, Stream::Artifact, &buffer[1..])?;
    buffer.fill(0);
    assert!(read_stream(&parent, Stream::Artifact, &mut buffer).is_err());
    read_stream(&parent, Stream::Artifact, &mut buffer[1..])?;
    assert_eq!(buffer[0], 0);
    assert!(buffer[1..].iter().all(|&byte| byte == 0x35));
    drop(parent);
    scratch.close()
}
