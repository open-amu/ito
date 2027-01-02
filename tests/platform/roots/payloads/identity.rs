//! A physical stamp binds a single payload to both its logical ID and
//! container. Never redirect a write after a selection was pinned.

use super::*;
#[cfg(windows)]
use crate::windows;
use ito_ports::files::FileIdentity;

#[test]
fn a_legacy_payload_group_cannot_be_extended_or_reinterpreted_as_an_auxiliary_base() {
    let (_temp, root) = registered();
    let legacy = root.prepare(&[payload("existing")]).expect("legacy");
    let files = root
        .prepare_payloads(&base(&root), &[file_id(9)], None)
        .expect("new");
    assert_eq!(
        root.prepare_payloads(&legacy, &[file_id(9)], None).err(),
        Some(InvalidPlan)
    );
    assert_eq!(root.pin_payloads(&legacy, &files).err(), Some(InvalidPlan));
    let mut forged = legacy.clone();
    forged.artifacts[0].target.kind = FileKind::Hidden;
    assert!(root.prepare_payloads(&forged, &[file_id(9)], None).is_err());
    root.drain(&legacy).expect("no locks retained").close();
}

#[test]
fn generated_paths_cannot_alias_an_auxiliary_object_or_a_directory_it_needs() {
    let (_temp, root) = registered();
    let selected = Payload::new(file_id(9), FileIdentity::new(27).expect("token"));
    let path = &selected.artifact.target.path;
    for conflict in [path.clone(), format!("{}/data", path.to_uppercase())] {
        let group = root
            .prepare(&[Target {
                path: conflict,
                kind: FileKind::Control,
            }])
            .expect("base");
        assert_eq!(
            Payload::check_group(&group, std::slice::from_ref(&selected)),
            Err(InvalidPlan)
        );
        for token in [group.root, group.container, group.artifacts[0].identity] {
            assert_eq!(
                Payload::check_group(&group, &[Payload::new(file_id(9), token)]),
                Err(InvalidPlan)
            );
        }
    }
}

#[test]
fn the_object_stamp_rejects_relabeling_even_when_the_selection_is_in_canonical_order() {
    let (_temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(3), file_id(9)], None)
        .expect("new");
    for mutate in 0..8 {
        let mut forged = files.clone();
        match mutate {
            0 => forged[1].file_id = file_id(3),
            1 => forged.swap(0, 1),
            2 => forged[1].artifact = files[0].artifact.clone(),
            3 => forged[1].artifact.target.kind = FileKind::Boundary,
            4 => forged[1].artifact.target.path = "../untrusted".into(),
            5 => forged[1].artifact.key = "other".into(),
            6 => forged[1].file_id = file_id(10),
            _ => {
                forged[0].artifact = files[1].artifact.clone();
                forged[1].artifact = files[0].artifact.clone();
            }
        }
        assert!(root.pin_payloads(&group, &forged).is_err());
        root.drain(&group).expect("no partial pin").close();
    }
}

#[test]
fn a_writer_rejects_valid_pins_from_another_container() {
    let (temp, root) = registered();
    let original = base(&root);
    let other = base(&root);
    let files = root
        .prepare_payloads(&original, &[file_id(1)], None)
        .expect("original");
    let pins = root.pin_payloads(&original, &files).expect("valid");
    let mut writer = root.write_handle(&other).expect("different lock");
    assert_eq!(writer.install_payloads(pins), Err(Unauthorized));
    assert_eq!(writer.write_payload(file_id(1), b"no"), Err(Unauthorized));
    let moved = path(&temp, &other, &files[0]);
    fs::rename(path(&temp, &original, &files[0]), &moved).expect("same inode, wrong container");
    assert!(root.pin_payloads(&other, &files).is_err());
    assert_eq!(fs::read(moved).expect("unchanged"), b"");
    root.drain(&original).expect("pins closed").close();
}

#[test]
fn an_installed_payload_keeps_its_descriptor_and_a_failed_final_audit_releases_all_pins() {
    let (temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(2)], None)
        .expect("new");
    let mut writer = root.write_handle(&group).expect("owner");
    writer
        .install_payloads(root.pin_payloads(&group, &files).expect("pin"))
        .expect("install");
    writer
        .write_payload(file_id(2), b"confirmed")
        .expect("first write");
    let original = path(&temp, &group, &files[0]);
    let drift = Drift::new(&original, Some(b"foreign"));
    // An audit may already be due. The descriptor cannot be redirected either way.
    let appended = writer.write_payload(file_id(2), b"+new").is_ok();
    assert!(writer.close().is_err());
    let expected: &[u8] = if appended {
        b"confirmed+new"
    } else {
        b"confirmed"
    };
    drift.check(expected);
    root.drain(&group).expect("released").close();
}

#[test]
fn replacement_between_pinning_and_installation_closes_both_selections() {
    let (temp, root) = registered();
    let group = base(&root);
    let mut writer = root.write_handle(&group).expect("main writer");
    let files = root
        .prepare_payloads(&group, &[file_id(2), file_id(7)], None)
        .expect("new");
    writer
        .install_payloads(root.pin_payloads(&group, &files[..1]).expect("first"))
        .expect("install");
    let next = root.pin_payloads(&group, &files).expect("second");
    let original = path(&temp, &group, &files[1]);
    let drift = Drift::new(&original, Some(b"foreign"));
    assert!(writer.install_payloads(next).is_err());
    for file in &files {
        assert_eq!(
            writer.write_payload(file.file_id, b"bad"),
            Err(Unauthorized)
        );
    }
    writer.close().expect("no installed selection");
    assert!(root.pin_payloads(&group, &files).is_err());
    drift.check(b"");
    drift.restore();
    let detached = temp.path().join("saved");
    fs::rename(&original, &detached).expect("move unpinned file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&detached, &original).expect("symlink");
    #[cfg(windows)]
    {
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).expect("junction target");
        windows::junction(&outside, &original);
    }
    assert!(root.pin_payloads(&group, &files).is_err());
    #[cfg(unix)]
    fs::remove_file(&original).expect("remove symlink");
    #[cfg(windows)]
    fs::remove_dir(&original).expect("remove junction");
    fs::hard_link(&detached, &original).expect("hardlink");
    assert!(root.pin_payloads(&group, &files).is_err());
    assert_eq!(fs::read(detached).expect("no redirection"), b"");
    root.drain(&group).expect("closed on rejection").close();
}

#[test]
fn a_changed_auxiliary_or_lost_guard_blocks_all_extensions() {
    let (temp, root) = registered();
    let group = base(&root);
    let mut writer = root.write_handle(&group).expect("owner");
    let files = root
        .prepare_payloads(&group, &[file_id(2)], None)
        .expect("one file");
    for target in [
        temp.path().join(group.name()).join("boundary"),
        temp.path().join(format!(".ito-lease-{}", group.name())),
    ] {
        let pending = root.pin_payloads(&group, &files).expect("still valid");
        #[cfg(unix)]
        let backup = temp.path().join("backup");
        #[cfg(unix)]
        fs::rename(&target, &backup).expect("move");
        #[cfg(windows)]
        {
            windows::pinned(&target);
            windows::untrust(&target);
        }
        assert!(writer.install_payloads(pending).is_err());
        assert_eq!(writer.write_payload(file_id(2), b"bad"), Err(Unauthorized));
        assert!(root.prepare_payloads(&group, &[file_id(3)], None).is_err());
        assert!(root.pin_payloads(&group, &files).is_err());
        #[cfg(unix)]
        {
            assert!(!target.exists());
            fs::rename(&backup, &target).expect("restore");
        }
        #[cfg(windows)]
        windows::restore(&target);
    }
    writer.close().expect("base intact again");
    root.drain(&group).expect("original guard").close();
}
