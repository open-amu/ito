//! The lease and the exact object, parent and spelling must all survive
//! the handoff between review, isolation and permanent removal.

#[path = "deletion/conflicts.rs"]
mod conflicts;
#[cfg(windows)]
#[path = "deletion/windows.rs"]
mod windows;

use ito_fs::{Root, create_private_directory};
use ito_ports::{
    deletion::{DeletionFiles, DeletionLocation, DeletionMember},
    files::{FileId, FileKind, FileRoot, Manifest, PayloadNames, PayloadRoot, Target},
    sources::FileName,
    store::{ProfileId, StoreFailure},
};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

use DeletionLocation::{Absent, Conflict, Isolated, Original};

struct Output {
    path: PathBuf,
    base: Manifest,
    member: DeletionMember,
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn key(name: &str) -> [u8; 32] {
    Sha256::digest(name.as_bytes()).into()
}

impl Output {
    fn new(name: &str) -> Self {
        let nonce = getrandom::u64().expect("nonce");
        let path = std::env::temp_dir().join(format!("ito-delete-{nonce:016x}"));
        create_private_directory(&path).expect("private output");
        let root = Root::register_downloads(&path, ProfileId::new(1).expect("profile"))
            .expect("registration");
        let base = root
            .prepare(&[
                Target {
                    kind: FileKind::Boundary,
                    path: "edge".into(),
                },
                Target {
                    kind: FileKind::Control,
                    path: "checkpoint".into(),
                },
            ])
            .expect("base");
        let file = FileId::new(1).expect("file");
        let names = PayloadNames {
            files: vec![FileName {
                file_id: file,
                path: name.into(),
                bytes: 4,
            }],
            folder: None,
            reserved: Vec::new(),
        };
        let guard = root.guard_payloads(&base).expect("reservation");
        let files = root
            .prepare_payloads(&base, &[file], Some(&names))
            .expect("named");
        let payload = &files[0];
        let saved = payload.saved.as_ref().expect("stable location");
        assert_eq!(saved.path, name);
        let mut parts = name.split('/');
        let leaf = key(parts.next_back().expect("leaf"));
        let member = DeletionMember::Payload {
            file,
            claim: payload.artifact.identity,
            identity: saved.identity,
            parent: saved.parent,
            inode: saved.inode,
            folders: parts.map(key).collect(),
            leaf,
        };
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
            .expect("install");
        writer
            .write_payload_at(file, 0, b"kept")
            .expect("payload bytes");
        assert_eq!(root.drain(&base).err(), Some(StoreFailure::Busy));
        writer.close().expect("writer stopped");
        assert_eq!(root.drain(&base).err(), Some(StoreFailure::Busy));
        guard.close();
        Self { path, base, member }
    }

    fn root(&self) -> Root {
        Root::open_downloads(&self.path)
            .expect("registered")
            .expect("existing")
    }

    fn container(&self) -> PathBuf {
        self.path.join(".ito").join(self.base.name())
    }

    fn isolated(&self) -> PathBuf {
        let mut names = fs::read_dir(self.container())
            .expect("container")
            .map(|item| item.expect("entry").path())
            .filter(|p| !p.ends_with("edge") && !p.ends_with("checkpoint"));
        let isolated = names.next().expect("one isolated file");
        assert!(names.next().is_none());
        isolated
    }

    fn conflict(&self) {
        let root = self.root();
        let drain = root.drain(&self.base).expect("exclusive");
        assert_eq!(
            root.deletion_location(&drain, &self.base, &self.member),
            Ok(Conflict)
        );
        assert!(root.isolate(&drain, &self.base, &self.member).is_err());
        assert!(root.erase(&drain, &self.base, &self.member).is_err());
    }
}

#[test]
fn a_reopened_exclusive_drain_observes_each_stage_without_reissuing_it() {
    let deepest = format!("{}episode", "a/".repeat(ito_ports::files::MAX_DEPTH - 1));
    for name in ["episode", "Album/Vol.1/episode", &deepest] {
        let output = Output::new(name);
        let base = &output.base;
        let item = &output.member;
        {
            let root = output.root();
            let drain = root.drain(base).expect("exclusive");
            assert_eq!(root.write_handle(base).err(), Some(StoreFailure::Busy));
            assert_eq!(root.deletion_location(&drain, base, item), Ok(Original));
            assert!(root.erase(&drain, base, item).is_err());
            root.isolate(&drain, base, item).expect("isolate");
            assert!(!output.path.join(name).exists());
            assert_eq!(fs::read(output.isolated()).expect("same data"), b"kept");
        }
        {
            let root = output.root();
            let drain = root.drain(base).expect("exclusive");
            assert_eq!(root.deletion_location(&drain, base, item), Ok(Isolated));
            assert!(root.isolate(&drain, base, item).is_err());
            root.erase(&drain, base, item).expect("erase");
        }
        let root = output.root();
        let drain = root.drain(base).expect("exclusive");
        assert_eq!(root.deletion_location(&drain, base, item), Ok(Absent));
        assert!(root.erase(&drain, base, item).is_err());
        assert!(root.isolate(&drain, base, item).is_err());
        assert_eq!(
            fs::read_dir(output.container()).expect("internal").count(),
            2
        );
    }
}

#[test]
fn cleaning_known_internal_files_retains_the_lease_payload_and_foreign_neighbors() {
    let output = Output::new("episode");
    let base = &output.base;
    let extra = output.container().join("other");
    fs::write(&extra, b"untouched").expect("neighbor");
    let root = output.root();
    let drain = root.drain(base).expect("exclusive");
    for index in 0..2 {
        let item = DeletionMember::Internal { index };
        assert_eq!(root.deletion_location(&drain, base, &item), Ok(Original));
        root.isolate(&drain, base, &item).expect("isolate");
        assert_eq!(root.deletion_location(&drain, base, &item), Ok(Isolated));
        root.erase(&drain, base, &item).expect("erase");
        assert_eq!(root.deletion_location(&drain, base, &item), Ok(Absent));
    }
    assert!(
        root.isolate(&drain, base, &DeletionMember::Internal { index: 2 })
            .is_err()
    );
    assert_eq!(fs::read(extra).expect("neighbor"), b"untouched");
    assert_eq!(
        fs::read(output.path.join("episode")).expect("preserved"),
        b"kept"
    );
    drain.close();
    root.drain(base).expect("lease intact").close();
}
