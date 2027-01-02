//! An eviction is durable before the next transfer. A full disk keeps
//! the old descriptor and prevents the new transfer.

use crate::{pin::tests::observe_sync, read_group::tests::group};
use ito_ports::{
    files::{ClosedGroup, FileRoot, GroupClosure, ManagedWrite, OPEN_FILES, PayloadRoot},
    store::StoreFailure,
};
use std::fs;

#[test]
fn a_seal_visits_only_changed_members_and_retries_even_after_full_disk() {
    let (_dir, root, base, files) = group(4);
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("select");
    observe_sync(false);
    writer
        .write_payload_at(files[0].file_id, 0, b"a")
        .expect("changed");
    writer.sync_pins().expect("synced");
    assert_eq!(observe_sync(false), 1);
    writer.sync_pins().expect("no changes");
    assert_eq!(observe_sync(true), 0);
    writer.write_boundary_at(0, 0, b"b").expect("boundary");
    assert_eq!(writer.sync_pins(), Err(StoreFailure::OutputFull));
    assert_eq!(observe_sync(false), 1);
    writer.sync_pins().expect("retry");
    assert_eq!(observe_sync(false), 1);
    writer.close().expect("release");
    assert_eq!(observe_sync(false), 0);
}

#[test]
fn a_full_eviction_preserves_the_writer_until_sync_and_checks_the_old_name() {
    let (dir, root, base, files) = group(OPEN_FILES + 1);
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("select");
    let file = files[0].file_id;
    let path = dir.0.join(base.name()).join(&files[0].artifact.target.path);
    let new = files[OPEN_FILES].file_id;
    writer.write_payload_at(file, 0, b"abc").expect("first");
    for item in &files[1..OPEN_FILES] {
        assert_eq!(
            writer.read_payload_at(item.file_id, 0, &mut [0]),
            Err(StoreFailure::Unavailable)
        );
    }
    assert_eq!(root.pinned_payloads(), OPEN_FILES);
    observe_sync(true);
    assert_eq!(
        writer.write_payload_at(new, 0, b"ignored"),
        Err(StoreFailure::OutputFull)
    );
    assert_eq!(root.pinned_payloads(), OPEN_FILES);
    assert_eq!(writer.payload_length(new), Ok(Some(0)));
    assert!(matches!(root.drain(&base), Err(StoreFailure::Busy)));
    let GroupClosure::Pending(mut writer) = writer.try_close_for_retirement().expect("deferred")
    else {
        panic!("must keep dirty handle");
    };
    assert_eq!(observe_sync(false), 2);
    writer
        .write_payload_at(new, 0, b"ok")
        .expect("retry eviction");
    assert_eq!(observe_sync(false), 1);
    writer.write_boundary_at(0, 0, b"x").expect("shared window");
    assert_eq!(root.pinned_payloads(), OPEN_FILES - 1);
    let moved = dir.0.join("moved");
    fs::rename(&path, &moved).expect("move");
    assert_eq!(
        writer.write_payload_at(file, 0, b"no"),
        Err(StoreFailure::Unauthorized)
    );
    fs::write(&path, b"fake").expect("replacement");
    assert_eq!(
        writer.write_payload_at(file, 0, b"no"),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read(path).expect("fake"), b"fake");
    assert_eq!(fs::read(moved).expect("original"), b"abc");
    assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
    assert_eq!(root.pinned_payloads(), 0);
}

#[test]
fn boundaries_share_the_same_window_even_beyond_the_old_selection_limit() {
    use ito_ports::files::{FileKind, Target};
    let (_dir, root, _, _) = group(1);
    let targets = (0..257)
        .map(|i| Target {
            path: format!("edge-{i}"),
            kind: FileKind::Boundary,
        })
        .collect::<Vec<_>>();
    let base = root.prepare(&targets).expect("all boundaries");
    let files = root
        .prepare_payloads(
            &base,
            &[ito_ports::files::FileId::new(1).expect("id")],
            None,
        )
        .expect("selection");
    let mut writer = root.write_handle(&base).expect("window");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("files"))
        .expect("install");
    writer.write_boundary_at(0, 0, b"a").expect("first");
    writer
        .write_payload_at(files[0].file_id, 0, b"b")
        .expect("payload");
    for index in 1..257 {
        writer.write_boundary_at(index, 0, b"x").expect("boundary");
    }
    assert_eq!(root.pinned_payloads(), 0);
    let mut byte = [0];
    writer.read_boundary_at(0, 0, &mut byte).expect("reopen");
    assert_eq!(byte, *b"a");
    writer
        .read_payload_at(files[0].file_id, 0, &mut byte)
        .expect("reopen selection");
    assert_eq!(byte, *b"b");
    writer.close().expect("close");
}

#[test]
fn a_seal_audits_evicted_changes_but_only_retirement_audits_unwritten_members() {
    let (dir, root, base, files) = group(OPEN_FILES + 2);
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("select");
    let first = files[0].file_id;
    let path = dir.0.join(base.name()).join(&files[0].artifact.target.path);
    writer.write_payload_at(first, 0, b"abc").expect("written");
    for item in &files[1..] {
        assert_eq!(
            writer.read_payload_at(item.file_id, 0, &mut [0]),
            Err(StoreFailure::Unavailable)
        );
    }
    writer.sync_pins().expect("sync before checkpoint");
    let moved = dir.0.join("moved");
    fs::rename(&path, &moved).expect("move after eviction");
    assert_eq!(
        ManagedWrite::flush(&mut writer),
        Err(StoreFailure::Unauthorized)
    );
    fs::rename(&moved, &path).expect("restore");
    ManagedWrite::flush(&mut writer).expect("seal verified change");
    fs::rename(&path, &moved).expect("move before any new write");
    ManagedWrite::flush(&mut writer).expect("nothing changed in this seal");
    assert_eq!(writer.check_pins(), Err(StoreFailure::Unauthorized));
    assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
}

#[test]
fn a_full_disk_during_exchange_or_detach_keeps_the_dirty_selection_until_retry() {
    for replacing in [false, true] {
        let (dir, root, base, files) = group(4);
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files[..2]).expect("pins"))
            .expect("install");
        writer
            .write_payload_at(files[0].file_id, 0, b"changed")
            .expect("write");
        observe_sync(true);
        let result = if replacing {
            writer.install_payloads(
                root.pin_payloads(&base, &files[2..])
                    .expect("new candidate"),
            )
        } else {
            writer.detach_payloads()
        };
        assert_eq!(result, Err(StoreFailure::OutputFull));
        assert!(!writer.has_payloads());
        assert_eq!(root.pinned_payloads(), 2);
        assert_eq!(
            writer.write_payload(files[0].file_id, b"late"),
            Err(StoreFailure::OutputFull)
        );
        assert_eq!(
            writer.write_payload(files[2].file_id, b"late"),
            Err(StoreFailure::OutputFull)
        );
        let path = |i: usize| dir.0.join(base.name()).join(&files[i].artifact.target.path);
        assert_eq!(fs::read(path(0)).expect("old"), b"changed");
        assert_eq!(fs::read(path(2)).expect("candidate"), b"");
        assert_eq!(observe_sync(false), 1);
        writer.detach_payloads().expect("retry prior sync");
        assert_eq!(observe_sync(false), 1);
        assert_eq!(root.pinned_payloads(), 0);
        writer.close().expect("clean");
    }
}

#[test]
fn an_evicted_boundary_that_disappears_is_not_a_short_piece() {
    let (dir, root, base, files) = group(OPEN_FILES + 1);
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("install");
    writer.write_boundary_at(0, 0, b"x").expect("boundary");
    for item in &files {
        assert_eq!(
            writer.read_payload_at(item.file_id, 0, &mut [0]),
            Err(StoreFailure::Unavailable)
        );
    }
    let path = dir.0.join(base.name()).join("edge");
    fs::rename(&path, dir.0.join("old-edge")).expect("unpin");
    let mut byte = [0xff];
    assert_eq!(
        writer.read_boundary_at(0, 0, &mut byte),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(byte, [0]);
    assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
}

#[test]
fn an_uncertain_sync_blocks_every_transfer_without_losing_or_resyncing_the_old_group() {
    for operation in ["install", "detach", "exchange", "flush", "evict"] {
        let (_dir, root, base, files) = group(OPEN_FILES + 1);
        let mut writer = root.write_handle(&base).expect("writer");
        let pins = || root.pin_payloads(&base, &files).expect("candidate");
        writer.install_payloads(pins()).expect("install");
        let id = files[0].file_id;
        writer.write_payload_at(id, 0, b"original").expect("dirty");
        if operation == "evict" {
            for item in &files[1..OPEN_FILES] {
                assert_eq!(
                    writer.read_payload_at(item.file_id, 0, &mut [0]),
                    Err(StoreFailure::Unavailable)
                );
            }
        }
        let held = root.pinned_payloads();
        crate::pin::tests::lose_one_sync();
        let refused = match operation {
            "detach" => writer.detach_payloads(),
            "install" => writer.try_install_payloads(pins()).map(drop),
            "exchange" => writer.prepare_exchange(pins()).map(drop),
            "flush" => ManagedWrite::flush(&mut writer),
            _ => writer.write_payload_at(files[OPEN_FILES].file_id, 0, b"x"),
        };
        let unknown = StoreFailure::OutcomeUnknown;
        assert_eq!(refused, Err(unknown));
        assert_eq!(root.pinned_payloads(), held, "{operation}");
        assert!(!writer.has_payloads());
        assert_eq!(observe_sync(false), 1);
        let mut out = [0xff];
        assert_eq!(writer.read_payload_at(id, 0, &mut out), Err(unknown));
        assert_eq!(out, [0]);
        assert_eq!(writer.write_payload_at(id, 0, b"late"), Err(unknown));
        assert_eq!(writer.write_boundary_at(0, 0, b"late"), Err(unknown));
        assert_eq!(writer.write_all(0, b"late"), Err(unknown));
        assert_eq!(writer.write_payload(id, b"late"), Err(unknown));
        assert_eq!(writer.install_payloads(pins()), Err(unknown));
        assert_eq!(writer.detach_payloads(), Err(unknown));
        assert_eq!(writer.sync_pins(), Err(unknown));
        assert_eq!(writer.check_pins(), Err(unknown));
        assert_eq!(writer.flush(), Err(unknown));
        assert_eq!(root.pinned_payloads(), held);
        assert_eq!(root.drain(&base).err(), Some(StoreFailure::Busy));
        assert_eq!(writer.try_close_for_retirement().err(), Some(unknown));
        assert_eq!(observe_sync(false), 0, "never retry the failed sync");
        assert_eq!(root.pinned_payloads(), 0);
        drop(root.drain(&base).expect("retired"));
    }
}
