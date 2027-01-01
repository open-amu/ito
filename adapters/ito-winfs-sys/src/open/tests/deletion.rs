//! Exercise the actual NTFS handle through isolation and final close.
//! A foreign object at either spelling must survive.

use super::super::deletion::has_delete_access;
use super::*;
use crate::{
    Failure, check_private, classify,
    handles::{check_kind, identity, normalized_name},
};

#[test]
fn a_publication_pin_keeps_the_verified_bytes_exclusive_through_rename() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("private");
    let target = OsStr::new("published");
    let mut writer = child(&root, name, Kind::CreateFile)?;
    writer.write_all(b"bytes")?;
    create_stream(&writer, Stream::Artifact, b"stamp")?;
    assert_eq!(
        classify(&publication(&root, name).expect_err("writer")),
        Failure::Busy
    );
    drop(writer);
    let mut file = publication(&root, name)?;
    let mut data = [0; 5];
    file.read_exact(&mut data)?;
    assert_eq!(&data, b"bytes");
    assert!(file.seek_write(b"x", 0).is_err());
    assert!(child(&root, name, Kind::Positioned).is_err());
    isolate(&file, &root, target)?;
    assert!(child(&root, target, Kind::Positioned).is_err());
    read_stream(&file, Stream::Artifact, &mut data)?;
    assert_eq!(&data, b"stamp");
    drop(file);
    assert_eq!(fs::read(scratch.path().join(target))?, b"bytes");
    drop(root);
    scratch.close()
}

#[test]
fn the_stamp_and_identity_follow_the_pin_but_a_replacement_survives() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("original");
    let isolated = OsStr::new("隔离-🦀");
    let folder = child(&root, "held".as_ref(), Kind::CreateDirectory)?;
    let mut writer = child(&root, name, Kind::CreateFile)?;
    writer.write_all(b"bytes")?;
    create_stream(&writer, Stream::Artifact, b"stamp")?;
    let original = identity(&writer)?;
    drop(writer);
    let file = deletion(&root, name)?;
    assert!(has_delete_access(&file)?);
    assert!(file.seek_read(&mut [0], 0).is_err());
    assert!(file.seek_write(b"x", 0).is_err());
    for current in [name, isolated] {
        if current == isolated {
            isolate(&file, &folder, isolated)?;
            assert!(!entry_exists(&root, name)?);
            child(&root, name, Kind::CreateFile)?.write_all(b"replacement")?;
        }
        check_private(&file)?;
        check_kind(&file, false)?;
        assert_eq!(identity(&file)?, original);
        assert_eq!(normalized_name(&file)?, current);
        let mut stamp = [0; 5];
        read_stream(&file, Stream::Artifact, &mut stamp)?;
        assert_eq!(&stamp, b"stamp");
        assert!(read_stream(&file, Stream::Artifact, &mut [0; 4]).is_err());
    }
    erase(&file)?;
    assert!(erase(&file).is_err());
    drop(file);
    assert!(!entry_exists(&folder, isolated)?);
    assert_eq!(fs::read(scratch.path().join(name))?, b"replacement");
    drop((folder, root));
    scratch.close()
}

#[test]
fn a_reader_or_another_delete_pin_blocks_deletion_until_close() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("original");
    drop(child(&root, name, Kind::CreateFile)?);
    let reader = child(&root, name, Kind::Read)?;
    assert!(!has_delete_access(&reader)?);
    assert!(isolate(&reader, &root, "forbidden".as_ref()).is_err());
    assert!(erase(&reader).is_err());
    assert_eq!(
        classify(&deletion(&root, name).expect_err("reader")),
        Failure::Busy
    );
    drop(reader);
    let file = deletion(&root, name)?;
    assert_eq!(
        classify(&deletion(&root, name).expect_err("other owner")),
        Failure::Busy
    );
    assert!(child(&root, name, Kind::Read).is_err());
    assert!(fs::remove_file(scratch.path().join(name)).is_err());
    drop(file);
    let file = deletion(&root, name)?;
    drop(file);
    assert!(entry_exists(&root, name)?);
    drop(root);
    scratch.close()
}

#[test]
fn the_longest_component_survives_a_close_and_independent_reopen() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("x");
    let longest = "q".repeat(255);
    let first = child(&root, name, Kind::CreateFile)?;
    let original = identity(&first)?;
    drop(first);
    let file = deletion(&root, name)?;
    isolate(&file, &root, longest.as_ref())?;
    drop(file);
    assert!(!entry_exists(&root, name)?);
    let recovered = deletion(&root, longest.as_ref())?;
    assert_eq!(identity(&recovered)?, original);
    isolate(&recovered, &root, name)?;
    assert!(!entry_exists(&root, longest.as_ref())?);
    erase(&recovered)?;
    drop(recovered);
    assert!(is_empty(&root)?);
    drop(root);
    scratch.close()
}

#[test]
fn malformed_names_and_no_replace_failures_leave_both_files_intact() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("original");
    let stranger = OsStr::new("other");
    child(&root, name, Kind::CreateFile)?.write_all(b"first")?;
    child(&root, stranger, Kind::CreateFile)?.write_all(b"second")?;
    let file = deletion(&root, name)?;
    for invalid in [
        "", ".", "..", "a.", "b ", "x:ads", r"a\b", "a/b", "n\0", "*",
    ] {
        assert!(deletion(&root, invalid.as_ref()).is_err());
        assert!(isolate(&file, &root, invalid.as_ref()).is_err());
    }
    let long = "🦀".repeat(128);
    assert_eq!(
        classify(&isolate(&file, &root, long.as_ref()).expect_err("long name")),
        Failure::OutOfRange
    );
    assert!(isolate(&file, &file, "new".as_ref()).is_err());
    assert_eq!(
        classify(&isolate(&file, &root, stranger).expect_err("occupied")),
        Failure::Unauthorized
    );
    drop(file);
    assert_eq!(fs::read(scratch.path().join(name))?, b"first");
    assert_eq!(fs::read(scratch.path().join(stranger))?, b"second");
    drop(root);
    scratch.close()
}

#[test]
fn missing_files_directories_and_hard_links_are_never_candidates() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = pin(scratch.path())?;
    let name = OsStr::new("original");
    assert!(deletion(&root, name).is_err());
    assert!(is_empty(&root)?);
    let sub = child(&root, "sub".as_ref(), Kind::CreateDirectory)?;
    assert!(deletion(&root, "sub".as_ref()).is_err());
    assert!(erase(&sub).is_err());
    assert!(isolate(&sub, &root, name).is_err());
    let path = scratch.path().join(name);
    fs::write(&path, b"shared")?;
    let alias = scratch.path().join("alias");
    fs::hard_link(&path, &alias)?;
    assert_eq!(
        classify(&deletion(&root, name).expect_err("two links")),
        Failure::Unauthorized
    );
    assert_eq!(fs::read(path)?, b"shared");
    assert_eq!(fs::read(alias)?, b"shared");
    drop((sub, root));
    scratch.close()
}
