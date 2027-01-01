//! Registration may create a missing leaf. A search must stay in the pinned
//! directory and count all entries, including names it cannot interpret.

use std::{
    ffi::OsStr,
    fs::{self, File},
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::PathBuf,
};

use super::super::{
    StoreFailure, create_hidden_directory, create_hidden_file, create_lineage, entries, identity,
    open_lineage, register_lineage, verified_root,
};

const MARKER: &str = ".ito-owner";

thread_local! {
    static REPLACE_INTERNAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_FLUSH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RETURN_EDGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(in crate::os::unix) fn before_sync(parent: &File) -> crate::Result<()> {
    if RETURN_EDGE.replace(false) {
        super::super::create_file(parent, "edge").expect("late file");
    }
    if FAIL_FLUSH.replace(false) {
        return Err(StoreFailure::Unavailable);
    }
    if REPLACE_INTERNAL.replace(false) {
        use rustix::fs::{Mode, mkdirat, renameat};
        renameat(parent, ".ito", parent, "original").expect("move the new directory");
        mkdirat(parent, ".ito", Mode::RWXU).expect("another private directory");
    }
    Ok(())
}

#[test]
fn a_new_occupant_during_inspection_flush_withholds_the_earlier_absence() {
    use crate::Root;
    use ito_ports::{
        deletion::{DeletionFiles, DeletionLocation, DeletionMember},
        files::{FileKind, FileRoot, Target},
        store::ProfileId,
    };

    let scratch = Scratch::new();
    let root = Root::register_downloads(&scratch.0, ProfileId::new(1).expect("profile"))
        .expect("register");
    let base = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    let item = DeletionMember::Internal { index: 0 };
    let drain = root.drain(&base).expect("exclusive");
    root.isolate(&drain, &base, &item).expect("isolate");
    RETURN_EDGE.set(true);
    assert_eq!(
        root.deletion_location(&drain, &base, &item),
        Ok(DeletionLocation::Conflict)
    );
    assert!(!RETURN_EDGE.get());
    assert!(root.erase(&drain, &base, &item).is_err());
    assert_eq!(
        fs::read_dir(scratch.0.join(".ito").join(base.name()))
            .expect("container")
            .count(),
        2
    );
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = getrandom::u64().expect("temporary name");
        let path = std::env::temp_dir().join(format!("ito-saved-{nonce:016x}"));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .expect("private parent");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn export_flush_failure_after_rename_leaves_the_copy_for_inspection_without_a_second_move() {
    use crate::ExportTarget;
    use ito_ports::export::ExportLocation;

    let scratch = Scratch::new();
    let parent = scratch.0.join("exports");
    crate::create_private_directory(&parent).expect("private destination");
    let path = parent.join("movie");
    let target = ExportTarget::open(&path, &scratch.0.join("tasks.db")).expect("destination");
    let mut stage = target
        .stage(ExportTarget::new_token().expect("token"))
        .expect("reserve");
    stage.append(b"kept").expect("append");
    let proof = stage.finish().expect("saved");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    FAIL_FLUSH.set(true);
    assert_eq!(
        target.publish(&proof, || Ok(()), || Ok(())),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(!FAIL_FLUSH.get());
    assert_eq!(fs::read(&path).expect("preserve"), b"kept");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Published)
    );
    assert_eq!(fs::read_dir(parent).expect("names").count(), 1);
}

#[test]
fn a_lost_flush_after_isolation_or_unlink_requires_readback_under_the_same_lease() {
    use crate::Root;
    use ito_ports::{
        deletion::{DeletionFiles, DeletionLocation, DeletionMember},
        files::{FileKind, FileRoot, Target},
        store::ProfileId,
    };

    let scratch = Scratch::new();
    let root = Root::register_downloads(&scratch.0, ProfileId::new(1).expect("profile"))
        .expect("register");
    let base = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    let item = DeletionMember::Internal { index: 0 };
    let drain = root.drain(&base).expect("exclusive");
    FAIL_FLUSH.set(true);
    assert_eq!(
        root.isolate(&drain, &base, &item),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(!FAIL_FLUSH.get());
    assert_eq!(
        root.deletion_location(&drain, &base, &item),
        Ok(DeletionLocation::Isolated)
    );
    FAIL_FLUSH.set(true);
    assert_eq!(
        root.erase(&drain, &base, &item),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(!FAIL_FLUSH.get());
    assert_eq!(
        root.deletion_location(&drain, &base, &item),
        Ok(DeletionLocation::Absent)
    );
}

#[test]
fn a_replacement_during_parent_sync_never_receives_the_internal_stamp() {
    use crate::{Root, os};
    use ito_ports::store::ProfileId;

    let scratch = Scratch::new();
    REPLACE_INTERNAL.set(true);
    assert_eq!(
        Root::register_downloads(&scratch.0, ProfileId::new(1).expect("profile")).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(!REPLACE_INTERNAL.get());
    assert!(scratch.0.join("original").is_dir());
    let stranger = File::open(scratch.0.join(".ito")).expect("replacement");
    assert_eq!(
        os::check_stamp_absent(&stranger, os::StampKind::Artifact),
        Ok(())
    );
    assert_eq!(
        fs::read_dir(scratch.0.join(".ito"))
            .expect("untouched")
            .count(),
        0
    );
}

#[test]
fn only_registration_creates_a_missing_leaf_and_it_keeps_an_existing_directory() {
    let scratch = Scratch::new();
    let path = scratch.0.join("Ito");
    assert!(register_lineage(&path.join("nested"), MARKER).is_err());
    assert!(open_lineage(&path, MARKER).is_err());
    assert!(!path.exists());
    let original = register_lineage(&path, MARKER).expect("create leaf");
    assert_eq!(original.payload_units(), 1024);
    let root = verified_root(&original).expect("new directory");
    assert_eq!(root.metadata().expect("mode").mode() & 0o077, 0);
    create_hidden_file(root, MARKER).expect("private seal");
    assert_eq!(
        create_lineage(&path, MARKER).err(),
        Some(StoreFailure::Unauthorized)
    );
    let next = register_lineage(&path, MARKER).expect("open existing leaf");
    let reopened = verified_root(&next).expect("existing directory");
    assert!(
        identity(reopened).expect("existing identity")
            == identity(root).expect("original identity")
    );
    assert!(register_lineage(&path.join("nested"), MARKER).is_err());
    assert!(!path.join("nested").exists());
    fs::rename(&path, scratch.0.join("moved")).expect("displace leaf");
    assert!(verified_root(&original).is_err());
    assert!(open_lineage(&path, MARKER).is_err());
    assert!(!path.exists());
}

#[test]
fn registration_never_creates_through_a_link_or_follows_one_at_the_leaf() {
    let scratch = Scratch::new();
    let link = scratch.0.join("link");
    let target = scratch.0.join("target");
    symlink(&target, &link).expect("dangling link");
    assert!(register_lineage(&link, MARKER).is_err());
    assert!(!target.exists());
    fs::create_dir(&target).expect("link target");
    assert!(register_lineage(&link, MARKER).is_err());
    assert!(register_lineage(&link.join("Ito"), MARKER).is_err());
    assert!(!target.join("Ito").exists());
}

#[test]
fn bounded_search_counts_every_non_dot_entry_in_the_original_directory() {
    let scratch = Scratch::new();
    let path = scratch.0.join("Ito");
    fs::create_dir(&path).expect("directory");
    let parent = File::open(&path).expect("pin");
    create_hidden_directory(&parent, ".ito").expect("private directory");
    create_hidden_file(&parent, MARKER).expect("private seal");
    symlink("missing", path.join("link")).expect("dangling link");
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let name = <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xff");
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let name = OsStr::new("payload");
    File::create_new(path.join(name)).expect("ordinary entry");
    let moved = scratch.0.join("moved");
    fs::rename(&path, &moved).expect("move pinned directory");
    fs::create_dir(&path).expect("replacement");
    for limit in 0..=5 {
        let mut found = std::collections::BTreeSet::new();
        entries(&parent, limit, |entry, inode| {
            let metadata = fs::symlink_metadata(moved.join(entry)).expect("original entry");
            assert_eq!(inode, u128::from(metadata.ino()));
            assert!(found.insert(entry.to_owned()));
            Ok(false)
        })
        .expect("bounded scan");
        assert_eq!(found.len(), limit.min(4));
        if limit >= 4 {
            for expected in [name, ".ito".as_ref(), MARKER.as_ref(), "link".as_ref()] {
                assert!(found.contains(expected));
            }
        }
    }
    let mut calls = 0;
    entries(&parent, 4, |_, _| {
        calls += 1;
        Ok(true)
    })
    .expect("stop at first match");
    assert_eq!(calls, 1);
    assert_eq!(
        entries(&parent, 4, |_, _| Err(StoreFailure::Busy)),
        Err(StoreFailure::Busy)
    );
}
