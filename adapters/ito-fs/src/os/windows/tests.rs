//! Only a confirmed missing leaf can be created. A rename search must
//! charge every returned name, even one that cannot be shown to the host.

use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
};

use super::*;

const MARKER: &str = ".ito-owner";

#[test]
fn failure_to_read_a_stream_never_proves_a_different_stamp() {
    use std::io::ErrorKind;
    for kind in [ErrorKind::UnexpectedEof, ErrorKind::InvalidData] {
        assert_eq!(stamp_error(kind.into()), StoreFailure::Unauthorized);
    }
    for kind in [
        ErrorKind::NotFound,
        ErrorKind::PermissionDenied,
        ErrorKind::Other,
    ] {
        assert_eq!(stamp_error(kind.into()), StoreFailure::Unavailable);
    }
    for (code, expected) in [
        (2, StoreFailure::Unauthorized), // ERROR_FILE_NOT_FOUND
        (3, StoreFailure::Unavailable),  // ERROR_PATH_NOT_FOUND
        (5, StoreFailure::Unavailable),  // ERROR_ACCESS_DENIED
        (32, StoreFailure::Busy),        // ERROR_SHARING_VIOLATION
    ] {
        assert_eq!(stamp_error(io::Error::from_raw_os_error(code)), expected);
    }
}

#[test]
fn registration_creates_only_a_missing_leaf_and_counts_the_full_drive_prefix() -> Result<()> {
    let scratch = tempfile::tempdir().expect("scratch");
    let path = scratch.path().join("🗂");
    assert!(register_lineage(&path.join("nested"), MARKER).is_err());
    assert!(!path.exists());
    assert!(open_lineage(&path, MARKER).is_err());
    assert!(!path.exists());
    let root = register_lineage(&path, MARKER)?;
    let directory = verified_root(&root)?;
    ito_winfs_sys::check_protected(directory).expect("private root");
    let units = path.as_os_str().encode_wide().count();
    assert_eq!(root.payload_units(), 259 - units - 1);
    let original = identity(directory)?;
    drop(root);

    let occupant = path.join("existing");
    fs::write(&occupant, b"untouched").expect("fixture");
    let reopened = register_lineage(&path, MARKER)?;
    assert!(identity(verified_root(&reopened)?)? == original);
    assert!(create_lineage(&path, MARKER).is_err());
    assert!(register_lineage(&occupant, MARKER).is_err());
    assert_eq!(fs::read(occupant).expect("unchanged"), b"untouched");
    drop(reopened);
    scratch.close().expect("all handles closed");
    Ok(())
}

#[test]
fn metadata_only_opens_report_the_stored_leaf() -> Result<()> {
    let scratch = tempfile::tempdir().expect("scratch");
    let root = create_lineage(&scratch.path().join("root"), MARKER)?;
    let parent = verified_root(&root)?;
    let leaf = "Episode 1 🗂.mkv";
    drop(create_file(parent, leaf)?);
    let file = open_file(parent, leaf, OpenMode::Audit)?;
    assert_eq!(stored_name(&file)?, leaf);
    drop((file, root));
    scratch.close().expect("no leaked handles");
    Ok(())
}

#[test]
fn visits_include_non_unicode_entries_and_stop_at_the_budget_or_first_decision() -> Result<()> {
    let scratch = tempfile::tempdir().expect("scratch");
    let root = create_lineage(&scratch.path().join("root"), MARKER)?;
    let parent = verified_root(&root)?;
    let invalid = OsString::from_wide(&[0xd800]);
    let file = open::child(parent, &invalid, Kind::CreateFile).expect("opaque name");
    let mut seen = Vec::new();
    entries(&file, 0, |_, _| panic!("must not even open a cursor"))?;
    entries(parent, 0, |_, _| panic!("zero budget"))?;
    entries(parent, 1, |name, inode| {
        seen.push((name.to_owned(), inode));
        Ok(false)
    })?;
    assert_eq!(seen, [(invalid, identity(&file)?.inode())]);
    drop(file);
    create_hidden_directory(parent, ".ito")?;
    create_hidden_file(parent, MARKER)?;
    for (limit, stop, expected) in [(2, false, 2), (5, true, 1), (4, false, 3)] {
        let mut calls = 0;
        entries(parent, limit, |_, _| {
            calls += 1;
            Ok(stop)
        })?;
        assert_eq!(calls, expected);
    }
    let mut calls = 0;
    let refused = entries(parent, 3, |_, _| {
        calls += 1;
        Err(StoreFailure::Busy)
    });
    assert_eq!(refused, Err(StoreFailure::Busy));
    assert_eq!(calls, 1);
    drop(root);
    scratch.close().expect("no leaked scan");
    Ok(())
}
