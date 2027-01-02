//! A name may change between two physical pins, while the directory stays locked.

use crate::{Root, create_private_directory};
use ito_ports::{
    files::{
        FileId, FileKind, FileRoot, ManagedRead, Manifest, Payload, PayloadRoot, ReadHandle, Target,
    },
    store::{ProfileId, StoreFailure},
};
use std::{fs, path::PathBuf};

pub(crate) struct Scratch(pub(crate) PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn group(count: usize) -> (Scratch, Root, Manifest, Vec<Payload>) {
    let nonce = getrandom::u64().expect("nonce");
    let dir = Scratch(std::env::temp_dir().join(format!("ito-members-{nonce:016x}")));
    create_private_directory(&dir.0).expect("private");
    let root = Root::register(&dir.0, ProfileId::new(1).expect("profile")).expect("root");
    let base = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    let ids = (1..=count)
        .map(|i| FileId::new(i as u64).expect("id"))
        .collect::<Vec<_>>();
    let files = root.prepare_payloads(&base, &ids, None).expect("files");
    (dir, root, base, files)
}

#[cfg(unix)]
#[test]
fn a_child_start_must_leave_the_last_directory_close_with_the_reader() {
    use crate::guard::children::{Pins, before_spawn};

    let (_dir, root, base, files) = group(1);
    let reader = root.read_group(&base, &files).expect("lease");
    // A fork duplicates the same open description until close-on-exec.
    let inherited = (reader.container.inherited_directory(), Pins::enter());
    drop(reader);
    assert!(matches!(root.write_handle(&base), Err(StoreFailure::Busy)));
    drop(inherited);
    drop(root.write_handle(&base).expect("writer after exec"));

    let reader = root.read_group(&base, &files).expect("second lease");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        threads.spawn(move || {
            let _quiet = before_spawn(|| tx.send("waiting").expect("wait"));
            tx.send("launch").expect("go");
        });
        let first = rx.recv();
        drop(reader);
        assert_eq!(first, Ok("waiting"));
        assert_eq!(rx.recv(), Ok("launch"));
    });
    drop(root.write_handle(&base).expect("writer"));
}

#[test]
fn an_evicted_read_pin_still_excludes_a_writer_and_checks_each_reopen() {
    let (dir, root, base, files) = group(130);
    let prefix = dir.0.join(base.name());
    let path = prefix.join(&files[0].artifact.target.path);
    fs::write(&path, b"abc").expect("fixture");
    fs::write(prefix.join("edge"), b"x").expect("boundary");
    let id = files[0].file_id;
    let mut reader = root.read_group(&base, &files).expect("group");
    assert!(root.pinned_payloads() <= ito_ports::files::OPEN_FILES);
    let mut byte = [0xcc];
    reader.read_payload_at(id, 1, &mut byte).expect("first");
    assert_eq!(byte, *b"b");
    reader.read_boundary_at(0, 0, &mut byte).expect("boundary");
    assert_eq!(byte, *b"x");
    for item in &files[1..] {
        assert_eq!(
            reader.read_payload_at(item.file_id, 0, &mut byte),
            Err(StoreFailure::Unavailable)
        );
        assert_eq!(byte, [0]);
        assert!(root.pinned_payloads() <= ito_ports::files::OPEN_FILES);
    }
    assert_eq!(root.write_handle(&base).err(), Some(StoreFailure::Busy));
    assert_eq!(root.drain(&base).err(), Some(StoreFailure::Busy));
    let moved = dir.0.join("old");
    fs::rename(&path, &moved).expect("move after eviction");
    let mut reject = || {
        byte.fill(0xcc);
        assert_eq!(
            reader.read_payload_at(id, 1, &mut byte),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(byte, [0]);
        assert_eq!(reader.check_pins(), Err(StoreFailure::Unauthorized));
    };
    reject();
    fs::write(&path, b"abc").expect("replacement");
    reject();
    fs::remove_file(&path).expect("remove impostor");
    fs::hard_link(&moved, &path).expect("alias");
    reject();
    fs::remove_file(&moved).expect("unlink alias");
    reader.read_payload_at(id, 2, &mut byte).expect("original");
    assert_eq!(byte, *b"c");
    reader.close().expect("close");
    assert_eq!(root.pinned_payloads(), 0);
    drop(root.drain(&base).expect("all released"));
}
