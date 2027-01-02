//! Exercise the mobile trust boundary with real Unix directories. The
//! application supplies a private parent, and only its last child can be created.

use super::{Lineage, create_directory, directory, mobile::traverse, verified_root};
use crate::{
    Result,
    os::{StampKind, create_stamp},
    root::owner::MARKER,
};
use ito_ports::{files::MAX_PATH_BYTES, store::StoreFailure};
use std::{
    fs::{self, File, Permissions},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = getrandom::u64().expect("nonce");
        let path = std::env::temp_dir().join(format!("ito-app-{nonce:016x}"));
        private(&path);
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private(path: &Path) {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .expect("private");
}

fn create(path: &Path) -> Result<Lineage> {
    traverse(path, MARKER, |parent, name| create_directory(parent, name))
}

#[test]
fn the_application_parent_is_shared_and_bound_through_every_audit() {
    let _pins = crate::guard::children::Pins::enter();
    let scratch = Scratch::new();
    let parent = scratch.0.join("application");
    private(&parent);
    let path = parent.join("downloads");
    let application = File::open(&parent).expect("application");
    application.try_lock().expect("exclusive");
    assert!(matches!(create(&path), Err(StoreFailure::Busy)));
    assert!(!path.exists());
    application.unlock().expect("release");
    let lineage = create(&path).expect("first open");
    let second = traverse(&path, MARKER, directory).expect("same name");
    verified_root(&lineage).expect("visible");
    let system = if cfg!(target_vendor = "apple") {
        1024
    } else {
        4096
    };
    assert_eq!(
        lineage.payload_bytes(),
        (system - path.as_os_str().len() - 2).min(MAX_PATH_BYTES)
    );
    assert!(matches!(
        application.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    let moved = scratch.0.join("moved");
    fs::rename(&parent, &moved).expect("move application");
    private(&parent);
    private(&path);
    assert!(matches!(
        verified_root(&lineage),
        Err(StoreFailure::Unauthorized)
    ));
    assert!(matches!(
        verified_root(&second),
        Err(StoreFailure::Unauthorized)
    ));
    drop((lineage, second));
    application.try_lock().expect("both pins released");
}

#[test]
fn a_changed_parent_or_child_cannot_keep_mobile_access() {
    let scratch = Scratch::new();
    let path = scratch.0.join("downloads");
    let lineage = create(&path).expect("open");
    for name in [&scratch.0, &path] {
        fs::set_permissions(name, Permissions::from_mode(0o720)).expect("grant write");
        assert!(matches!(
            verified_root(&lineage),
            Err(StoreFailure::Unauthorized)
        ));
        fs::set_permissions(name, Permissions::from_mode(0o700)).expect("private");
        verified_root(&lineage).expect("same owner");
    }
    let moved = scratch.0.join("moved");
    fs::rename(&path, &moved).expect("move child");
    symlink(&moved, &path).expect("alias");
    assert!(matches!(
        verified_root(&lineage),
        Err(StoreFailure::Unauthorized)
    ));
    assert!(traverse(&path, MARKER, directory).is_err());
}

#[test]
fn links_bad_components_shared_permissions_or_managed_parents_block_creation() {
    let scratch = Scratch::new();
    let parent = scratch.0.join("private");
    private(&parent);
    let path = parent.join("child");
    let link = scratch.0.join("link");
    symlink(&parent, &link).expect("alias");
    for invalid in [
        PathBuf::from("relative/child"),
        PathBuf::from("/"),
        link.join("child"),
        parent.join("../private/child"),
        parent.join("./child"),
        parent.join("child/"),
    ] {
        assert!(matches!(create(&invalid), Err(StoreFailure::Unauthorized)));
        assert!(!path.exists());
    }
    fs::set_permissions(&parent, Permissions::from_mode(0o702)).expect("grant other write");
    assert!(matches!(create(&path), Err(StoreFailure::Unauthorized)));
    fs::set_permissions(&parent, Permissions::from_mode(0o700)).expect("private");
    fs::write(parent.join(MARKER), b"sealed").expect("marker");
    assert!(matches!(create(&path), Err(StoreFailure::Unauthorized)));
    fs::remove_file(parent.join(MARKER)).expect("remove marker");
    for (name, kind) in [("root", StampKind::Root), ("member", StampKind::Artifact)] {
        let directory = parent.join(name);
        private(&directory);
        create_stamp(&File::open(&directory).expect("directory"), kind, b"sealed").expect("stamp");
        assert!(matches!(
            create(&directory.join("child")),
            Err(StoreFailure::Unauthorized)
        ));
        assert!(!directory.join("child").exists());
    }
    assert!(!path.exists());
}
