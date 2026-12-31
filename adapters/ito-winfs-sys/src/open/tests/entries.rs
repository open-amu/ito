//! A second scan cannot disturb the first cursor. Creating internal
//! entries never changes an existing user's attributes.

use std::{collections::BTreeMap, ffi::OsString};

use super::*;
use crate::handles::{attributes, identity};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;

#[test]
fn simultaneous_scans_return_stored_long_names_and_the_pinned_object_numbers() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    let mut expected = BTreeMap::<OsString, u128>::new();
    let longest = "x".repeat(253) + "🗂";
    for (name, kind) in [
        ("directory", Kind::CreateDirectory),
        ("stored spelling.mkv", Kind::CreateFile),
        (&longest, Kind::CreateFile),
    ] {
        let file = child(&parent, name.as_ref(), kind)?;
        expected.insert(name.into(), identity(&file)?.1);
    }
    let mut first = entries(&parent)?;
    let head = first.next().expect("first real entry")?;
    assert_eq!(
        entries(&parent)?.collect::<io::Result<BTreeMap<_, _>>>()?,
        expected
    );
    assert!(!is_empty(&parent)?);
    let mut remainder = expected;
    assert_eq!(remainder.remove(&head.0), Some(head.1));
    assert_eq!(first.collect::<io::Result<BTreeMap<_, _>>>()?, remainder);
    drop(parent);
    scratch.close()
}

#[test]
fn only_new_hidden_entries_receive_hidden_attributes_and_protected_permissions() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    for (name, kind, ordinary, visible) in [
        (
            ".ito-owner",
            Kind::CreateHiddenFile,
            "file",
            Kind::CreateFile,
        ),
        (
            ".ito",
            Kind::CreateHiddenDirectory,
            "dir",
            Kind::CreateDirectory,
        ),
    ] {
        let internal = child(&parent, name.as_ref(), kind)?;
        crate::check_protected(&internal)?;
        assert_ne!(attributes(&internal)? & FILE_ATTRIBUTE_HIDDEN, 0);
        assert!(child(&parent, name.as_ref(), kind).is_err());
        let original = child(&parent, ordinary.as_ref(), visible)?;
        let before = attributes(&original)?;
        assert_eq!(before & FILE_ATTRIBUTE_HIDDEN, 0);
        assert!(child(&parent, ordinary.as_ref(), kind).is_err());
        assert_eq!(attributes(&original)?, before);
    }
    drop(parent);
    scratch.close()
}
