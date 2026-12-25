//! Close and cancellation return all locks. Reads may coexist with the
//! single writer, and release requires every lease to be gone.

use std::io::Read;

use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{FileKind, FileRoot, Target},
    store::StoreFailure,
};

use super::{payload, profile, registered};

#[test]
fn drain_requires_every_reader_and_writer_and_excludes_new_leases() {
    let (temp, root) = registered();
    let manifest = root
        .prepare(&[payload("a"), payload("b")])
        .expect("prepare");
    let mut writer = root.write_handle(&manifest).expect("writer");
    let first = root.reader(&manifest, 0).expect("first reader");
    let mut second = root.reader(&manifest, 1).expect("second reader");
    assert_eq!(root.write_handle(&manifest).err(), Some(StoreFailure::Busy));
    assert_eq!(root.drain(&manifest).err(), Some(StoreFailure::Busy));
    assert_eq!(writer.write_all(2, b"bad"), Err(StoreFailure::OutOfRange));
    writer.write_all(1, b"written").expect("payload");
    root.close();
    writer.close().expect("sync files");

    let restarted = Root::register(temp.path(), profile(1)).expect("new host");
    first.close().expect("final audit");
    assert_eq!(restarted.drain(&manifest).err(), Some(StoreFailure::Busy));
    let mut text = String::new();
    second
        .read_to_string(&mut text)
        .expect("read after restart");
    assert_eq!(text, "written");
    drop(second);
    let proof = restarted.drain(&manifest).expect("drained");
    assert_eq!(
        restarted.reader(&manifest, 0).err(),
        Some(StoreFailure::Busy)
    );
    assert_eq!(
        restarted.write_handle(&manifest).err(),
        Some(StoreFailure::Busy)
    );
    assert_eq!(restarted.drain(&manifest).err(), Some(StoreFailure::Busy));
    assert_eq!(
        WriteHandle::attach(temp.path(), profile(1), &manifest).err(),
        Some(StoreFailure::Busy)
    );
    drop(proof);
    restarted
        .reader(&manifest, 1)
        .expect("unlocked")
        .close()
        .expect("audit");
}

#[test]
fn readers_keep_independent_positions_across_short_reads_eof_and_append() {
    let (_temp, root) = registered();
    let group = root.prepare(&[payload("item")]).expect("prepare");
    let mut writer = root.write_handle(&group).expect("writer");
    writer.write_all(0, b"abc").expect("prefix");
    let mut first = root.reader(&group, 0).expect("first reader");
    let mut second = root.reader(&group, 0).expect("second reader");

    let mut prefix = [0; 2];
    first.read_exact(&mut prefix).expect("first prefix");
    assert_eq!(&prefix, b"ab");
    let mut buffer = [0xff; 4];
    assert_eq!(first.read(&mut buffer).expect("short read"), 1);
    assert_eq!(&buffer, b"c\xff\xff\xff");
    buffer.fill(0xff);
    for _ in 0..2 {
        assert_eq!(first.read(&mut buffer).expect("at EOF"), 0);
        assert_eq!(buffer, [0xff; 4]);
    }
    second.read_exact(&mut buffer[..1]).expect("second prefix");
    assert_eq!(buffer[0], b'a');

    writer.write_all(0, b"de").expect("append");
    writer.close().expect("flush");
    let mut suffix = Vec::new();
    first.read_to_end(&mut suffix).expect("new bytes");
    assert_eq!(suffix, b"de");
    first.close().expect("first audit");
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    second.read_exact(&mut buffer).expect("remaining bytes");
    assert_eq!(&buffer, b"bcde");
    second.close().expect("second audit");
    root.drain(&group).expect("readers closed").close();
}

#[test]
fn all_auxiliary_files_are_writable_but_only_payload_can_be_leased() {
    let (_temp, root) = registered();
    let targets = [
        payload("video"),
        Target {
            path: "boundary".into(),
            kind: FileKind::Boundary,
        },
        Target {
            path: "video.tmp".into(),
            kind: FileKind::Temporary,
        },
        Target {
            path: "control".into(),
            kind: FileKind::Control,
        },
        Target {
            path: ".part".into(),
            kind: FileKind::Hidden,
        },
    ];
    let manifest = root.prepare(&targets).expect("all outputs");
    let mut writer = root.write_handle(&manifest).expect("exclusive group");
    for index in 0..targets.len() {
        writer.write_all(index, b"valid").expect("write target");
    }
    writer.close().expect("close");
    root.reader(&manifest, 0)
        .expect("payload")
        .close()
        .expect("audit");
    for index in 1..targets.len() {
        assert_eq!(
            root.reader(&manifest, index).err(),
            Some(StoreFailure::Unauthorized)
        );
    }
    assert_eq!(
        root.reader(&manifest, targets.len()).err(),
        Some(StoreFailure::OutOfRange)
    );
}

#[test]
fn a_surviving_writer_blocks_reopen_of_its_group_but_allows_independent_work() {
    let (temp, root) = registered();
    let original = root.prepare(&[payload("same")]).expect("first group");
    let mut writer = root.write_handle(&original).expect("writer");
    drop(root);
    let next = Root::register(temp.path(), profile(1)).expect("same profile");
    let unrelated = next.prepare(&[payload("same")]).expect("new group");
    let mut other = next.write_handle(&unrelated).expect("different group");
    assert_eq!(next.write_handle(&original).err(), Some(StoreFailure::Busy));
    assert_eq!(next.drain(&original).err(), Some(StoreFailure::Busy));
    writer.write_all(0, b"a").expect("original");
    other.write_all(0, b"b").expect("independent");
    drop((writer, other));
    for (group, expected) in [(&original, b"a"), (&unrelated, b"b")] {
        let mut bytes = Vec::new();
        next.reader(group, 0)
            .expect("read")
            .read_to_end(&mut bytes)
            .expect("payload");
        assert_eq!(&bytes, expected);
        next.drain(group).expect("released by drop").close();
    }
}

#[test]
fn a_manifest_cannot_reorder_or_omit_files_or_relabel_them_as_payload() {
    let (_temp, root) = registered();
    let hidden = Target {
        path: ".part".into(),
        kind: FileKind::Hidden,
    };
    let manifest = root.prepare(&[payload("video"), hidden]).expect("prepare");
    let mut forged = manifest.clone();
    forged.artifacts[1].target.kind = FileKind::Payload;
    assert!(root.reader(&forged, 1).is_err());
    assert!(root.write_handle(&forged).is_err());
    let mut reordered = manifest.clone();
    reordered.artifacts.swap(0, 1);
    assert!(root.reader(&reordered, 1).is_err());
    assert!(root.write_handle(&reordered).is_err());
    let mut partial = manifest.clone();
    partial.artifacts.pop();
    assert!(root.write_handle(&partial).is_err());
    assert!(root.drain(&partial).is_err());
    root.drain(&manifest).expect("intact group").close();
}
