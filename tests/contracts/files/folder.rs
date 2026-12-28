//! A lost file can qualify a synced group for retirement only under the
//! original root and lease. A replacement cannot inherit that exception.

use ito_contracts::managed_root;
use ito_ports::{
    files::{ClosedGroup, FileKind, FileRoot, ManagedWrite, Target},
    store::{ProfileId, StoreFailure},
};
use std::{fs, os::unix::fs::symlink};

#[test]
fn a_missing_folder_can_end_custody_but_never_attest_a_checkpoint_or_a_regular_close() {
    for retire in [true, false] {
        let (temp, root) = managed_root(ProfileId::new(7).expect("profile"));
        let path = temp.path();
        let group = root.prepare(&[edge()]).expect("group");
        let mut writer = root.write_handle(&group).expect("writer");
        fs::remove_dir_all(path.join(group.name())).expect("remove visible group");
        writer.sync_pins().expect("sync the original descriptor");
        assert_eq!(writer.flush(), Err(StoreFailure::Unauthorized));
        assert_eq!(
            writer.write_boundary_at(0, 0, &[1]),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
        if retire {
            assert_eq!(
                writer.close_for_retirement(),
                Ok(ClosedGroup::MissingContainer)
            );
        } else {
            assert_eq!(writer.close(), Err(StoreFailure::Unauthorized));
        }
        root.drain(&group)
            .expect("writer released its lease")
            .close();
    }
}

fn edge() -> Target {
    Target {
        path: "edge".into(),
        kind: FileKind::Boundary,
    }
}

fn checkpoint() -> Target {
    Target {
        path: "checkpoint".into(),
        kind: FileKind::Control,
    }
}

#[test]
fn missing_members_allow_only_unsealed_retirement_after_all_pins_sync() {
    for moved in [false, true] {
        for retire in [true, false] {
            let (temp, root) = managed_root(ProfileId::new(7).expect("profile"));
            let group = root.prepare(&[edge(), checkpoint()]).expect("group");
            let folder = temp.path().join(group.name());
            let mut writer = root.write_handle(&group).expect("writer");
            writer.write_boundary_at(0, 0, b"original").expect("write");
            let moved_path = temp.path().join("saved");
            if moved {
                fs::rename(folder.join("edge"), &moved_path).expect("move edge");
            } else {
                fs::remove_file(folder.join("edge")).expect("unlink edge");
            }
            writer.sync_pins().expect("sync original handles");
            assert_eq!(writer.flush(), Err(StoreFailure::Unauthorized));
            assert_eq!(
                writer.write_boundary_at(0, 0, b"x"),
                Err(StoreFailure::Unauthorized)
            );
            assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
            if retire {
                let closed = writer.close_for_retirement().expect("retired");
                assert_eq!(closed, ClosedGroup::MissingMember);
            } else {
                assert_eq!(writer.close(), Err(StoreFailure::Unauthorized));
            }
            root.drain(&group).expect("lease released").close();
            assert!(!folder.join("edge").exists());
            assert!(folder.join("checkpoint").is_file());
            if moved {
                assert_eq!(fs::read(moved_path).expect("moved bytes"), b"original");
            }
        }
    }
}

#[test]
fn one_missing_member_cannot_hide_a_replacement_an_alias_or_a_lost_lease() {
    enum Change {
        Replace,
        Link,
        Alias,
        MovedAlias,
        LoseLease,
    }
    for change in [
        Change::Replace,
        Change::Link,
        Change::Alias,
        Change::MovedAlias,
        Change::LoseLease,
    ] {
        let (temp, root) = managed_root(ProfileId::new(7).expect("profile"));
        let group = root.prepare(&[edge(), checkpoint()]).expect("group");
        let mut writer = root.write_handle(&group).expect("writer");
        let folder = temp.path().join(group.name());
        let control = folder.join("checkpoint");
        let saved = temp.path().join("saved");
        if matches!(change, Change::MovedAlias) {
            fs::rename(folder.join("edge"), &saved).expect("move first member");
        } else {
            fs::remove_file(folder.join("edge")).expect("unlink first member");
        }
        match change {
            Change::Replace => {
                fs::remove_file(&control).expect("unlink second member");
                fs::write(&control, b"other").expect("substitute");
            }
            Change::Link => {
                symlink(temp.path().join("absent"), folder.join("edge")).expect("dangling link")
            }
            Change::Alias => fs::hard_link(&control, temp.path().join("alias")).expect("alias"),
            Change::MovedAlias => fs::hard_link(saved, temp.path().join("alias")).expect("alias"),
            Change::LoseLease => {
                fs::remove_file(temp.path().join(format!(".ito-lease-{}", group.name())))
                    .expect("lose lease")
            }
        }
        if matches!(change, Change::LoseLease) {
            assert!(writer.sync_pins().is_err());
            assert!(writer.close_for_retirement().is_err());
        } else {
            writer.sync_pins().expect("original descriptors");
            assert!(writer.flush().is_err());
            assert!(writer.write_boundary_at(0, 0, b"x").is_err());
            assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
            assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
            assert!(root.write_handle(&group).is_err());
        }
        if matches!(change, Change::Replace) {
            assert_eq!(fs::read(control).expect("untouched replacement"), b"other");
        }
    }
}

#[test]
fn a_replacement_link_alias_or_missing_lease_cannot_use_the_lost_folder_exception() {
    enum Change {
        Replace,
        Link,
        Alias,
        MovedAlias,
        LoseLease,
    }
    for change in [
        Change::Replace,
        Change::Link,
        Change::Alias,
        Change::MovedAlias,
        Change::LoseLease,
    ] {
        let (temp, root) = managed_root(ProfileId::new(7).expect("profile"));
        let path = temp.path();
        let group = root.prepare(&[edge()]).expect("group");
        let mut writer = root.write_handle(&group).expect("writer");
        let original = path.join(group.name());
        let elsewhere = path.join("moved");
        if !matches!(change, Change::Alias) {
            fs::rename(&original, &elsewhere).expect("move");
        }
        match change {
            Change::Replace => fs::create_dir(&original).expect("replace"),
            Change::Link => symlink(&elsewhere, &original).expect("link"),
            Change::Alias => {
                fs::hard_link(original.join("edge"), path.join("alias")).expect("alias")
            }
            Change::MovedAlias => {
                fs::hard_link(elsewhere.join("edge"), path.join("alias")).expect("moved alias")
            }
            Change::LoseLease => fs::remove_file(path.join(format!(".ito-lease-{}", group.name())))
                .expect("lose lease"),
        }
        if matches!(change, Change::LoseLease) {
            assert!(writer.sync_pins().is_err());
            assert!(writer.close_for_retirement().is_err());
        } else {
            writer.sync_pins().expect("original descriptors");
            assert!(writer.flush().is_err());
            assert!(writer.write_boundary_at(0, 0, b"x").is_err());
            assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
            assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
            assert!(root.write_handle(&group).is_err());
        }
        if matches!(change, Change::LoseLease) {
            assert!(root.drain(&group).is_err());
        } else {
            root.drain(&group)
                .expect("closed despite audit failure")
                .close();
        }
    }
}

#[test]
fn a_replaced_root_cannot_certify_a_changed_group_or_release_its_lease() {
    let (temp, root) = managed_root(ProfileId::new(7).expect("profile"));
    let group = root.prepare(&[edge()]).expect("group");
    let mut writer = root.write_handle(&group).expect("writer");
    let sibling = tempfile::tempdir().expect("same volume");
    let original = sibling.path().join("original");
    fs::rename(temp.path(), &original).expect("move root");
    ito_contracts::create_private_directory(temp.path()).expect("replacement");
    assert!(writer.sync_pins().is_err());
    assert!(writer.close_for_retirement().is_err());
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Unavailable));
    assert!(
        fs::read_dir(temp.path())
            .expect("replacement")
            .next()
            .is_none()
    );
    fs::remove_dir(temp.path()).expect("empty replacement");
    fs::rename(original, temp.path()).expect("return original");
    root.drain(&group).expect("original group").close();
}
