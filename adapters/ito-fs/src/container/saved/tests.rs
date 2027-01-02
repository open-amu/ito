//! An existing name can force a different spelling, never a different
//! owner. A later selection must recognize a directory it already owns.

#[cfg(unix)]
mod absolute;
mod replacement;
pub(super) mod reservations;
pub(super) mod search;

use super::*;
use crate::Root;
use ito_ports::{
    files::{FileKind, FileRoot, PayloadNames, PayloadRoot, Target},
    sources::FileName,
    store::ProfileId,
};
use std::{fs, path::PathBuf};

#[cfg(unix)]
impl Container {
    pub(crate) fn inherited_directory(&self) -> File {
        self.directory.try_clone().expect("duplicate on fork")
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn output() -> (Scratch, Manifest, Root) {
    let nonce = getrandom::u64().expect("temporary name");
    let path = std::env::temp_dir().join(format!("ito-tree-{nonce:016x}"));
    crate::create_private_directory(&path).expect("private test directory");
    let scratch = Scratch(path);
    let root = Root::register_downloads(&scratch.0, ProfileId::new(1).expect("profile"))
        .expect("register");
    let base = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    (scratch, base, root)
}

fn reserve(
    root: &Root,
    base: &Manifest,
    top: Option<&str>,
    files: &[(u64, &str)],
) -> Result<Vec<Payload>> {
    let _guard = root.guard_payloads(base)?;
    let names = PayloadNames {
        reserved: Vec::new(),
        folder: top.map(str::to_owned),
        files: files
            .iter()
            .map(|&(slot, path)| FileName {
                file_id: FileId::new(slot).expect("file"),
                bytes: 1,
                path: path.into(),
            })
            .collect(),
    };
    let ids = names
        .files
        .iter()
        .map(|name| name.file_id)
        .collect::<Vec<_>>();
    root.prepare_payloads(base, &ids, Some(&names))
}

fn paths(files: &[Payload]) -> Vec<&str> {
    files
        .iter()
        .map(|file| file.saved.as_ref().expect("location").path.as_str())
        .collect()
}

#[test]
fn a_collision_in_a_nested_folder_reuses_only_the_same_logical_directory_after_reopen() {
    let (scratch, base, root) = output();
    reserve(&root, &base, None, &[(1, "Album/start")]).expect("first choice");
    let parent = scratch.0.join("Album");
    let foreign = parent.join("Tracks");
    fs::create_dir(&foreign).expect("foreign directory");
    fs::write(foreign.join("a"), b"foreign").expect("stranger");
    let chosen = reserve(
        &root,
        &base,
        Some("Album"),
        &[
            (2, "Album/Tracks/a"),
            (3, "Album/Tracks/b"),
            (4, "Album/Tracks(1)/a"),
        ],
    )
    .expect("allocate two disjoint subtrees");
    assert_eq!(
        paths(&chosen),
        [
            "Album/Tracks(1)/a",
            "Album/Tracks(1)/b",
            "Album/Tracks(1)(1)/a"
        ]
    );
    root.close();
    let root = Root::open_downloads(&scratch.0)
        .expect("reopen")
        .expect("existing");
    let next = reserve(&root, &base, Some("Album"), &[(5, "Album/Tracks/c")]).expect("extend");
    assert_eq!(paths(&next), ["Album/Tracks(1)/c"]);
    assert_eq!(fs::read(foreign.join("a")).expect("untouched"), b"foreign");
    assert_eq!(fs::read_dir(&foreign).expect("not adopted").count(), 1);
    assert_eq!(fs::read_dir(&parent).expect("siblings").count(), 4);
}

#[test]
fn a_substituted_directory_never_supplies_a_member_or_accepts_writes_for_an_earlier_choice() {
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "Album/Tracks/a")]).expect("choice");
    let original = scratch.0.join("Album/Tracks");
    let moved = scratch.0.join("Album/away");
    fs::rename(&original, &moved).expect("replace parent");
    fs::create_dir(&original).expect("foreign directory");
    fs::rename(moved.join("a"), original.join("a")).expect("move original object back");
    assert_eq!(root.locate(&base, &files).expect("missing"), [None]);
    assert_eq!(
        root.pin_payloads(&base, &files).err(),
        Some(StoreFailure::Unauthorized)
    );
    fs::rename(scratch.0.join("Album"), scratch.0.join("away")).expect("replace top");
    fs::create_dir(scratch.0.join("Album")).expect("foreign top");
    assert_eq!(
        reserve(&root, &base, Some("Album"), &[(2, "Album/other")]).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        fs::read_dir(scratch.0.join("Album"))
            .expect("stranger")
            .count(),
        0
    );
}

#[test]
fn canonical_and_case_collisions_keep_the_original_extension_and_stem_space() {
    let (scratch, base, root) = output();
    for name in ["e\u{301} .MKV", "É (1).mkv"] {
        fs::write(scratch.0.join(name), b"foreign").expect("stranger");
    }
    let files = reserve(&root, &base, None, &[(1, "É .mkv")]).expect("distinct spelling");
    assert_eq!(paths(&files), ["É (2).mkv"]);
    for name in ["e\u{301} .MKV", "É (1).mkv"] {
        assert_eq!(
            fs::read(scratch.0.join(name)).expect("untouched"),
            b"foreign"
        );
    }
}

#[test]
fn preflight_rejects_an_unsafe_leaf_before_creating_its_parent() {
    let (scratch, base, root) = output();
    for path in [
        "Album/../b",
        "Album/.ito",
        "Album/LPT0.mkv",
        "Album/COM0",
        "Album/\u{202e}exe",
    ] {
        assert_eq!(SavedFile::check_path(path), Err(StoreFailure::InvalidPlan));
        assert_eq!(
            reserve(&root, &base, None, &[(1, path)]).err(),
            Some(StoreFailure::InvalidPlan)
        );
    }
    assert!(!scratch.0.join("Album").exists());
    assert_eq!(SavedFile::check_path("Album/b"), Ok(()));
    assert_eq!(
        SavedFile {
            parent: root.identity().expect("registered root"),
            identity: root.identity().expect("reserved parent cannot be reused"),
            path: "Album/b".into(),
            inode: None
        }
        .check(),
        Err(StoreFailure::InvalidPlan)
    );
}

#[cfg(unix)]
#[test]
fn a_short_leaf_at_the_path_limit_can_still_receive_a_collision_suffix() {
    let (_scratch, base, mut root) = output();
    root.use_relative_limit();
    let paths_at_limit = format!(
        "{}/{}/{}/{}/a",
        "x".repeat(255),
        "y".repeat(255),
        "z".repeat(255),
        "p".repeat(254)
    );
    assert_eq!(paths_at_limit.len(), 1024);
    let first = reserve(&root, &base, None, &[(1, &paths_at_limit)]).expect("original");
    let second = reserve(
        &root,
        &base,
        Some(&"x".repeat(255)),
        &[(2, &paths_at_limit)],
    )
    .expect("another slot with a colliding name");
    assert_ne!(paths(&first), paths(&second));
    assert_eq!(paths(&first)[0], paths_at_limit);
    assert_eq!(
        paths(&second)[0],
        format!(
            "{}/{}/{}/a",
            "x".repeat(255),
            "y".repeat(255),
            "z".repeat(255)
        )
    );
    assert!(
        root.pin_payloads(&base, &[first[0].clone(), second[0].clone()])
            .is_ok()
    );
}
