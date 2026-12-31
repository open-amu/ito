//! Absolute disk roots have one visible UTF-16 budget. Every generated
//! name must fit before a reservation can create anything.

use std::{fs, os::windows::ffi::OsStrExt};

use super::*;

#[test]
fn non_disk_roots_and_ambiguous_components_are_refused() {
    for invalid in [
        r"C:\",
        r"C:folder",
        r"\folder",
        r"folder",
        r"\\server\share\root",
        r"\\?\UNC\server\share\root",
        r"\\.\C:\root",
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}\root",
        r"C:\a\.\b",
        r"C:\a\..\b",
        r"C:\a.\b",
        r"C:\a \b",
        r"C:\a:stream\b",
        r"\\?\C:\a\.\b",
    ] {
        assert_eq!(
            Root::register(Path::new(invalid), profile()).err(),
            Some(StoreFailure::Unauthorized)
        );
    }
}

#[test]
fn protected_creation_and_verbatim_reopen_preserve_the_same_lock_and_identity() {
    let temp = tempfile::tempdir().expect("parent");
    let path = temp.path().join("managed");
    let root = Root::create_and_register(&path, profile()).expect("create and register");
    let token = root.identity().expect("identity");
    let directory = pin(&path);
    ito_winfs_sys::check_private(&directory).expect("private root");
    assert_eq!(
        root.case_sensitive(),
        handles::case_sensitive(&directory).expect("flag")
    );
    let verbatim = fs::canonicalize(&path).expect("verbatim path");
    assert_eq!(
        Root::register(&verbatim, profile()).err(),
        Some(StoreFailure::Busy)
    );
    root.close();
    assert_eq!(
        Root::create_and_register(&path, profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    let reopened = Root::register(&verbatim, profile()).expect("same user");
    assert_eq!(reopened.identity(), Ok(token));
    reopened.close();
    drop(directory);
    temp.close().expect("no leaked pins");
}

#[test]
fn length_includes_the_directory_and_non_bmp_names_before_any_creation() {
    let temp = tempfile::tempdir().expect("parent");
    let path = temp.path().join("🗂");
    let root = Root::create_and_register(&path, profile()).expect("register");
    let units = path.as_os_str().encode_wide().count();
    let name = "x".repeat(259 - units - 34 - 2) + "🗂";
    let over = payload(&format!("{name}x"));
    assert_eq!(
        root.check_targets(std::slice::from_ref(&over)),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(root.prepare(&[over]).err(), Some(StoreFailure::OutOfRange));
    assert_eq!(fs::read_dir(&path).expect("root entries").count(), 1);
    let group = root
        .prepare(&[payload(&name)])
        .expect("exactly 259 UTF-16 units");
    root.close();
    let moved = path.with_file_name("longer");
    fs::rename(&path, &moved).expect("move closed root");
    let root = Root::register(&moved, profile()).expect("reopen");
    assert_eq!(
        root.write_handle(&group).err(),
        Some(StoreFailure::OutOfRange)
    );
    root.drain(&group)
        .expect("only the lease is needed")
        .close();
}

#[test]
fn only_the_actual_payload_spelling_counts_towards_the_visible_limit() {
    use ito_ports::{
        files::{FileId, PayloadNames, PayloadRoot},
        sources::FileName,
    };
    use std::os::windows::fs::MetadataExt;

    const HIDDEN: u32 = 2;
    let scratch = tempfile::tempdir().expect("parent");
    let parent = scratch.path();
    let path = parent.join("r".repeat(199 - parent.as_os_str().encode_wide().count()));
    let root = Root::register_downloads(&path, profile()).expect("200 UTF-16 units");
    let base = root
        .prepare(&[
            Target {
                path: "checkpoint".into(),
                kind: FileKind::Control,
            },
            Target {
                path: "edge".into(),
                kind: FileKind::Boundary,
            },
        ])
        .expect("the internal group fits");
    let file_id = FileId::new(1).expect("file");
    let guard = root.guard_payloads(&base).expect("reservation");
    assert_eq!(
        root.prepare_payloads(&base, &[file_id], None).err(),
        Some(StoreFailure::OutOfRange)
    );
    let private = path.join(".ito").join(base.name());
    assert_eq!(fs::read_dir(private).expect("base alone").count(), 2);
    let stem = "a".repeat(52);
    let names = PayloadNames {
        reserved: Vec::new(),
        folder: None,
        files: vec![FileName {
            file_id,
            path: format!("{stem}🗂z.mkv"),
            bytes: 1,
        }],
    };
    let files = root
        .prepare_payloads(&base, &[file_id], Some(&names))
        .expect("visible spelling fits");
    let leaf = format!("{stem}🗂.mkv");
    assert_eq!(files[0].saved.as_ref().expect("visible file").path, leaf);
    assert_eq!(path.join(&leaf).as_os_str().encode_wide().count(), 259);
    for internal in [".ito-owner", ".ito"] {
        assert_ne!(
            fs::metadata(path.join(internal))
                .expect("hidden")
                .file_attributes()
                & HIDDEN,
            0
        );
    }
    assert_eq!(
        fs::metadata(path.join(&leaf))
            .expect("payload")
            .file_attributes()
            & HIDDEN,
        0
    );
    drop(root.pin_payloads(&base, &files).expect("pin selection"));
    drop(guard);
    root.close();
    let root = Root::open_downloads(&path)
        .expect("reopen")
        .expect("registered");
    assert_eq!(root.locate(&base, &files).expect("locate"), [Some(leaf)]);
    drop(root.pin_payloads(&base, &files).expect("pin again"));
    root.close();
    scratch.close().expect("release handles");
}

#[test]
fn a_conflicting_share_is_retryable_after_the_external_handle_closes() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let path = temp.path().join(group.name()).join("video");
    let owner = File::options()
        .read(true)
        .share_mode(0)
        .open(path)
        .expect("exclusive share");
    assert_eq!(root.reader(&group, 0).err(), Some(StoreFailure::Busy));
    drop(owner);
    drop(root.reader(&group, 0).expect("share released"));
}

#[cfg(feature = "windows-fixtures")]
#[test]
fn a_case_sensitive_root_still_rejects_ambiguous_targets_before_reservation() {
    let temp = ito_contracts::ManagedDir::new().expect("private root");
    let path = temp.path();
    let enabled = std::process::Command::new("fsutil.exe")
        .args(["file", "SetCaseSensitiveInfo"])
        .arg(path)
        .arg("enable")
        .output()
        .expect("enable case sensitivity on the empty fixture");
    assert!(enabled.status.success(), "case-sensitive NTFS required");
    assert!(handles::case_sensitive(&pin(path)).expect("root flag"));

    let root = Root::register(path, profile()).expect("sensitive root");
    assert!(root.case_sensitive());
    let names = [payload("Video"), payload("video")];
    assert_eq!(root.check_targets(&names), Err(StoreFailure::InvalidPlan));
    assert_eq!(root.prepare(&names).err(), Some(StoreFailure::InvalidPlan));
    assert_eq!(fs::read_dir(path).expect("only the seal").count(), 1);

    let group = root.prepare(&names[..1]).expect("unique name");
    let container = path.join(group.name());
    assert!(handles::case_sensitive(&pin(&container)).expect("inherited flag"));
    assert!(container.join("Video").try_exists().expect("original"));
    assert!(
        !container
            .join("video")
            .try_exists()
            .expect("distinct spelling")
    );
    root.reader(&group, 0)
        .expect("exact spelling")
        .close()
        .expect("release reader");
    root.close();
    temp.close().expect("no leaked handles");
}
