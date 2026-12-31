//! Failure to verify a matching directory entry cannot establish absence.
//! A distinct stamped object may legitimately reuse a retired file number.

use super::*;
use ito_ports::files::DrainLease;

fn refused(root: &Root, base: &Manifest, files: &[Payload], reason: StoreFailure) {
    assert_eq!(
        DrainLease::acquire(root, base.clone())
            .expect("exclusive")
            .replace_missing(files.to_vec(), &[])
            .err(),
        Some(reason)
    );
    drop(root.write_handle(base).expect("released"));
}

#[cfg(unix)]
#[test]
fn a_same_folder_rename_past_the_relative_limit_cannot_authorize_replacement() {
    use rustix::fs::renameat;
    let (scratch, base, mut root) = output();
    root.use_relative_limit();
    let prefix = [
        "a".repeat(255),
        "b".repeat(255),
        "c".repeat(255),
        "d".repeat(254),
    ]
    .join("/");
    let path = format!("{prefix}/x");
    assert_eq!(path.len(), 1024);
    let files = reserve(&root, &base, None, &[(1, &path)]).expect("at limit");
    assert_eq!(paths(&files), [path.as_str()]);
    let anchor = Anchor::attach(&scratch.0, root.profile()).expect("anchor");
    let token = base.name();
    let output = Output {
        anchor: &anchor,
        token: &token,
    };
    let (parent, _, _) = output.parent(&path).expect("parent");
    renameat(&parent, "x", &parent, "xx").expect("one byte longer");
    refused(&root, &base, &files, StoreFailure::OutOfRange);
    assert!(!os::entry_exists(&parent, "x").expect("no replacement"));
    renameat(&parent, "xx", &parent, "x").expect("restore");
    drop(root.pin_payloads(&base, &files).expect("same stamp"));
}

#[cfg(windows)]
#[test]
fn a_rename_from_259_to_260_units_is_out_of_range_even_on_the_original_inode() {
    let (scratch, base, root) = output();
    let prefix = scratch.0.to_str().expect("test root");
    let drive = prefix.strip_prefix(r"\\?\").unwrap_or(prefix);
    let leaf = "x".repeat(258 - drive.encode_utf16().count());
    let files = reserve(&root, &base, None, &[(1, &leaf)]).expect("at limit");
    assert_eq!(paths(&files), [leaf.as_str()]);
    let original = scratch.0.join(&leaf);
    fs::write(&original, b"original").expect("seed");
    let long = format!(r"{drive}\{leaf}x");
    assert_eq!(long.encode_utf16().count(), 260);
    let verbatim = PathBuf::from(format!(r"\\?\{long}"));
    fs::rename(&original, &verbatim).expect("rename beyond visible path limit");
    refused(&root, &base, &files, StoreFailure::OutOfRange);
    assert_eq!(root.locate(&base, &files), Err(StoreFailure::OutOfRange));
    assert!(!original.try_exists().expect("no replacement"));
    fs::rename(&verbatim, &original).expect("restore");
    drop(root.pin_payloads(&base, &files).expect("same stamp"));
    assert_eq!(fs::read(original).expect("unchanged"), b"original");
}

#[test]
fn an_unsupported_spelling_blocks_replacement_of_every_member_before_creation() {
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "Album/a"), (2, "Album/b")]).expect("two files");
    let album = scratch.0.join("Album");
    fs::remove_file(album.join("a")).expect("missing");
    fs::rename(album.join("b"), album.join(".hidden")).expect("unsupported name");
    assert_eq!(
        root.locate(&base, &files).expect("no public paths"),
        [None, None]
    );
    refused(&root, &base, &files, StoreFailure::Unauthorized);
    assert_eq!(fs::read_dir(&album).expect("unchanged").count(), 1);
    fs::rename(album.join(".hidden"), album.join("b")).expect("restore");
    drop(
        root.pin_payloads(&base, &files[1..])
            .expect("original stamp"),
    );
}

#[test]
fn a_second_link_is_not_evidence_that_a_selected_file_disappeared() {
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "film")]).expect("one file");
    let alias = scratch.0.join("alias");
    fs::hard_link(scratch.0.join("film"), &alias).expect("second link");
    refused(&root, &base, &files, StoreFailure::Unauthorized);
    assert!(!scratch.0.join("film(1)").exists());
    fs::remove_file(alias).expect("original only");
    drop(root.pin_payloads(&base, &files).expect("original stamp"));
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn an_opaque_name_is_no_evidence_of_absence() {
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt;
    #[cfg(windows)]
    use std::os::windows::ffi::OsStringExt;
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "film")]).expect("one file");
    #[cfg(windows)]
    let leaf = std::ffi::OsString::from_wide(&[0xd800]);
    #[cfg(target_os = "linux")]
    let leaf = std::ffi::OsString::from_vec(vec![0xff]);
    let original = scratch.0.join("film");
    let opaque = scratch.0.join(leaf);
    fs::rename(&original, &opaque).expect("opaque name");
    refused(&root, &base, &files, StoreFailure::Unauthorized);
    assert!(!original.try_exists().expect("no replacement"));
    fs::rename(&opaque, &original).expect("restore");
    drop(root.pin_payloads(&base, &files).expect("original stamp"));
}

#[test]
fn a_reused_number_with_another_members_stamp_allows_only_the_missing_replacement() {
    let (scratch, base, root) = output();
    let mut files =
        reserve(&root, &base, None, &[(1, "Album/a"), (2, "Album/b")]).expect("two files");
    let album = scratch.0.join("Album");
    fs::remove_file(album.join("a")).expect("missing");
    fs::rename(album.join("b"), album.join("new")).expect("rename");
    fs::write(album.join("new"), b"retained").expect("seed");
    let reused = files[1].saved.as_ref().expect("second").inode;
    files[0].saved.as_mut().expect("first").inode = reused;
    let lease = DrainLease::acquire(&root, base)
        .expect("exclusive")
        .replace_missing(files, &[])
        .expect("replace only first");
    let (_, _, before, after) = lease.verified();
    assert!(before[0] != after[0] && before[1] == after[1]);
    lease.check_pins().expect("independent stamps");
    drop(lease);
    assert_eq!(fs::read(album.join("a")).expect("new"), b"");
    assert_eq!(fs::read(album.join("new")).expect("retained"), b"retained");
    assert!(!album.join("b").exists());
}
