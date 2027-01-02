//! A failed final check of the source must not strand a private copy
//! which no caller ever received.

use super::*;
use crate::create_private_directory;
use ito_ports::{
    files::{FileKind, FileRoot, Target},
    store::ProfileId,
};
use std::{cell::Cell, fs, path::PathBuf};

thread_local! {
    static MOVE: Cell<Option<PathBuf>> = const { Cell::new(None) };
}

pub(super) fn before_close() {
    if let Some(group) = MOVE.take() {
        fs::rename(&group, group.with_file_name("moved")).expect("displace the source");
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn losing_source_custody_before_return_discards_only_the_uncommitted_stage() {
    let nonce = getrandom::u64().expect("nonce");
    let path = std::env::temp_dir().join(format!("ito-cancel-{nonce:016x}"));
    create_private_directory(&path).expect("private");
    let scratch = Scratch(path);
    let source = scratch.0.join("in");
    let out = scratch.0.join("out");
    create_private_directory(&out).expect("target parent");
    let root =
        Root::register_downloads(&source, ProfileId::new(1).expect("profile")).expect("register");
    let base = root
        .prepare(&[Target {
            kind: FileKind::Control,
            path: "checkpoint".into(),
        }])
        .expect("source");
    let file = FileId::new(1).expect("file");
    let guard = root.guard_payloads(&base).expect("guard");
    let payloads = root
        .prepare_payloads(&base, &[file], None)
        .expect("payloads");
    guard.close();
    let target =
        ExportTarget::open(&out.join("copy"), &scratch.0.join("tasks.db")).expect("target");
    let parent = source.join(".ito");
    MOVE.set(Some(parent.join(base.name())));
    assert_eq!(
        target
            .stage_from(
                ExportTarget::new_token().expect("token"),
                &root,
                &base,
                &payloads,
                file,
                0
            )
            .err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(MOVE.take().is_none());
    assert!(parent.join("moved/checkpoint").is_file());
    assert_eq!(fs::read_dir(out).expect("target folder").count(), 0);
    root.drain(&base).expect("source pins released").close();
}
