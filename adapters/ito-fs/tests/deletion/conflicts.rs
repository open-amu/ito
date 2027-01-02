//! A stale grant or a second directory entry can only refuse the
//! operation. Neither a matching name nor equal bytes replace proof.

use super::*;

#[test]
fn another_leaf_digest_cannot_borrow_an_isolation_when_the_original_name_is_occupied() {
    let output = Output::new("episode");
    let root = output.root();
    let base = &output.base;
    let drain = root.drain(base).expect("exclusive");
    root.isolate(&drain, base, &output.member).expect("isolate");
    let original = output.path.join("episode");
    fs::write(&original, b"new").expect("new occupant");
    let mut changed = output.member.clone();
    if let DeletionMember::Payload { leaf, .. } = &mut changed {
        *leaf = key("different");
    }
    assert!(root.erase(&drain, base, &changed).is_err());
    assert_eq!(fs::read(&original).expect("new occupant"), b"new");
    assert_eq!(fs::read(output.isolated()).expect("preserved"), b"kept");
}

#[test]
fn neither_a_renamed_member_nor_its_identical_replacement_is_accepted() {
    let output = Output::new("Album/episode");
    let name = output.path.join("Album/episode");
    let moved = name.with_file_name("renamed");
    fs::rename(&name, &moved).expect("rename");
    output.conflict();
    fs::write(&name, b"kept").expect("foreign copy");
    output.conflict();
    assert_eq!(fs::read(&name).expect("foreign"), b"kept");
    assert_eq!(fs::read(&moved).expect("original"), b"kept");
    fs::remove_file(&name).expect("drop foreign copy");
    fs::rename(&moved, &name).expect("return");
    fs::hard_link(&name, &moved).expect("second link");
    output.conflict();
    assert_eq!(fs::read(&name).expect("original"), b"kept");
    assert_eq!(fs::read(&moved).expect("alias"), b"kept");
}

#[test]
fn a_new_parent_cannot_supply_the_original_file_to_an_old_grant() {
    let output = Output::new("Album/Tracks/episode");
    let parent = output.path.join("Album/Tracks");
    let moved = parent.with_file_name("moved");
    fs::rename(&parent, &moved).expect("replace parent");
    fs::create_dir(&parent).expect("foreign parent");
    fs::rename(moved.join("episode"), parent.join("episode")).expect("move original");
    output.conflict();
    assert_eq!(
        fs::read(parent.join("episode")).expect("preserved"),
        b"kept"
    );
}

#[test]
fn a_late_arrival_or_a_new_link_prevents_erasing_a_verified_isolated_file() {
    let output = Output::new("episode");
    {
        let root = output.root();
        let drain = root.drain(&output.base).expect("exclusive");
        root.isolate(&drain, &output.base, &output.member)
            .expect("isolate");
    }
    let isolated = output.isolated();
    let moved = isolated.with_file_name("other");
    fs::rename(&isolated, &moved).expect("unrequested rename while isolated");
    output.conflict();
    assert_eq!(fs::read(&moved).expect("renamed file untouched"), b"kept");
    fs::rename(&moved, &isolated).expect("restore isolation slot");
    let original = output.path.join("episode");
    fs::write(&original, b"winner").expect("new owner");
    output.conflict();
    assert_eq!(fs::read(&original).expect("winner"), b"winner");
    fs::remove_file(&original).expect("drop winner");
    let alias = output.path.join("link");
    fs::hard_link(&isolated, &alias).expect("second link");
    output.conflict();
    assert_eq!(fs::read(&isolated).expect("original"), b"kept");
    assert_eq!(fs::read(&alias).expect("alias"), b"kept");
    fs::remove_file(&alias).expect("remove link");
    fs::rename(&isolated, &alias).expect("move original");
    fs::write(&isolated, b"kept").expect("foreign occupant");
    output.conflict();
    assert_eq!(fs::read(&isolated).expect("foreign occupant"), b"kept");
    assert_eq!(fs::read(&alias).expect("preserved"), b"kept");
}

#[test]
fn the_drain_cannot_authorize_a_second_manifest_root_or_altered_lock_record() {
    let output = Output::new("episode");
    let root = output.root();
    let drain = root.drain(&output.base).expect("exclusive");
    let mut base = output.base.clone();
    base.artifacts.swap(0, 1);
    assert!(root.isolate(&drain, &base, &output.member).is_err());
    let second = root
        .prepare(&[Target {
            kind: FileKind::Boundary,
            path: "edge".into(),
        }])
        .expect("second");
    let internal = DeletionMember::Internal { index: 0 };
    assert!(root.isolate(&drain, &second, &internal).is_err());
    let other = Output::new("episode");
    assert!(
        other
            .root()
            .isolate(&drain, &output.base, &output.member)
            .is_err()
    );
    let lease = output
        .path
        .join(".ito")
        .join(format!(".ito-lease-{}", output.base.name()));
    fs::write(lease, b"foreign lock").expect("changed record");
    assert!(root.isolate(&drain, &output.base, &output.member).is_err());
    assert_eq!(
        fs::read(output.path.join("episode")).expect("original"),
        b"kept"
    );
    assert_eq!(
        fs::read(other.path.join("episode")).expect("other"),
        b"kept"
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_link_in_the_original_slot_never_becomes_absence() {
    let output = Output::new("episode");
    let original = output.path.join("episode");
    fs::remove_file(&original).expect("remove original");
    std::os::unix::fs::symlink("missing", &original).expect("link");
    output.conflict();
    assert_eq!(
        fs::read_link(original).expect("link preserved"),
        PathBuf::from("missing")
    );
}

fn external_reader(path: PathBuf) -> fs::File {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.share_mode(1 | 2); // Permit reads and writes, deny deletion.
    let reader = options.open(path).expect("external program");
    #[cfg(unix)]
    reader.try_lock_shared().expect("held externally");
    reader
}

#[test]
fn a_cooperating_open_reader_blocks_each_change_until_its_lock_is_released() {
    let output = Output::new("episode");
    let root = output.root();
    let drain = root.drain(&output.base).expect("exclusive group");
    let open = external_reader(output.path.join("episode"));
    assert_eq!(
        root.isolate(&drain, &output.base, &output.member),
        Err(StoreFailure::Busy)
    );
    assert_eq!(
        root.deletion_location(&drain, &output.base, &output.member),
        Ok(Original)
    );
    drop(open);
    root.isolate(&drain, &output.base, &output.member)
        .expect("retry");
    let open = external_reader(output.isolated());
    assert_eq!(
        root.erase(&drain, &output.base, &output.member),
        Err(StoreFailure::Busy)
    );
    drop(open);
    assert_eq!(fs::read(output.isolated()).expect("isolated"), b"kept");
    root.erase(&drain, &output.base, &output.member)
        .expect("retry");
    assert_eq!(
        root.deletion_location(&drain, &output.base, &output.member),
        Ok(Absent)
    );
}

#[test]
fn malformed_depth_and_other_roles_cannot_authorize_deletion() {
    let output = Output::new("episode");
    let root = output.root();
    let drain = root.drain(&output.base).expect("exclusive");
    let mut changed = output.member.clone();
    if let DeletionMember::Payload { folders, .. } = &mut changed {
        *folders = vec![key("parent"); ito_ports::files::MAX_DEPTH];
    }
    assert_eq!(
        root.isolate(&drain, &output.base, &changed),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(
        fs::read(output.path.join("episode")).expect("preserved"),
        b"kept"
    );
    let other = root
        .prepare(&[Target {
            kind: FileKind::Control,
            path: "edge".into(),
        }])
        .expect("private unrelated file");
    let drain = root.drain(&other).expect("other exclusive");
    assert_eq!(
        root.isolate(&drain, &other, &DeletionMember::Internal { index: 0 }),
        Err(StoreFailure::InvalidPlan)
    );
    assert!(
        output
            .path
            .join(".ito")
            .join(other.name())
            .join("edge")
            .is_file()
    );
}
