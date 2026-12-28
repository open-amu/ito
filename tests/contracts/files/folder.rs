//! Only the absence of this container under the original root and lease
//! can qualify a synced group for retirement without an ordinary close.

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

#[test]
fn a_replacement_link_alias_or_missing_lease_cannot_use_the_lost_folder_exception() {
    enum Change {
        Replace,
        Link,
        Alias,
        LoseLease,
    }
    for change in [
        Change::Replace,
        Change::Link,
        Change::Alias,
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
            Change::LoseLease => fs::remove_file(path.join(format!(".ito-lease-{}", group.name())))
                .expect("lose lease"),
        }
        assert!(writer.sync_pins().is_err());
        assert!(writer.close_for_retirement().is_err());
        if matches!(change, Change::LoseLease) {
            assert!(root.drain(&group).is_err());
        } else {
            root.drain(&group)
                .expect("closed despite audit failure")
                .close();
        }
    }
}
