//! Changing a selection never rewrites the immutable group or transfers its
//! directory lock. An individual ID keeps its object across reselection.

#[path = "payloads/identity.rs"]
mod identity;
#[path = "payloads/positioned.rs"]
mod positioned;
#[path = "payloads/read.rs"]
mod read;

use std::{fs, path::PathBuf};

use ito_contracts::ManagedDir;
use ito_domain::FileId;
use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{
        FileKind, FileRoot, ManagedPayload, ManagedWrite, Manifest, OPEN_FILES, Payload,
        PayloadLease, PayloadRoot, Target,
    },
    store::StoreFailure::{Busy, InvalidPlan, OutOfRange, Unauthorized},
};

use super::{drift::Drift, payload, profile, registered};

fn file_id(number: u64) -> FileId {
    FileId::new(number).expect("file identity")
}

fn base(root: &Root) -> Manifest {
    root.prepare(&[
        Target {
            path: "boundary".into(),
            kind: FileKind::Boundary,
        },
        Target {
            path: "meta/control".into(),
            kind: FileKind::Control,
        },
    ])
    .expect("auxiliary group")
}

fn path(temp: &ManagedDir, group: &Manifest, file: &Payload) -> PathBuf {
    temp.path()
        .join(group.name())
        .join(&file.artifact.target.path)
}

#[test]
fn the_managed_writer_audits_both_groups_without_releasing_any_pin_during_flush() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = [file_id(2), file_id(7)];
    let files = root
        .prepare_payloads(&group, &selected, None)
        .expect("payloads");
    let mut writer = root.write_handle(&group).expect("exclusive writer");
    assert_eq!(writer.base_count(), group.artifacts.len());
    assert!(writer.has_boundary(0));
    assert!(!writer.has_boundary(1));
    assert!(!writer.has_boundary(usize::MAX));
    assert!(!ManagedWrite::has_payloads(&writer));
    assert_eq!(root.pinned_payloads(), 0);
    let pins = root.pin_payloads(&group, &files).expect("pins");
    assert_eq!(root.pinned_payloads(), selected.len());
    assert!(pins.matches(&selected));
    assert!(!pins.matches(&selected[..1]));
    assert!(!pins.matches(&[selected[1], selected[0]]));
    assert!(!pins.matches(&[selected[0], file_id(9)]));
    ManagedWrite::install_payloads(&mut writer, pins).expect("install");
    ManagedWrite::write_payload_at(&mut writer, selected[0], 0, b"ab").expect("payload");
    ManagedWrite::write_boundary_at(&mut writer, 0, 0, b"cd").expect("boundary");
    ManagedWrite::flush(&mut writer).expect("flush both");
    let mut bytes = [0; 2];
    ManagedWrite::read_payload_at(&mut writer, selected[0], 0, &mut bytes).expect("payload");
    assert_eq!(&bytes, b"ab");
    ManagedWrite::read_boundary_at(&mut writer, 0, 0, &mut bytes).expect("boundary");
    assert_eq!(&bytes, b"cd");

    for original in [
        path(&temp, &group, &files[1]),
        temp.path().join(group.name()).join("boundary"),
    ] {
        ManagedWrite::write_payload_at(&mut writer, selected[1], 0, b"ef").expect("new payload");
        ManagedWrite::write_boundary_at(&mut writer, 0, 0, b"cd").expect("new boundary");
        let drift = Drift::new(&original, None);
        assert!(ManagedWrite::check_pins(&writer).is_err());
        assert!(ManagedWrite::flush(&mut writer).is_err());
        assert!(ManagedWrite::has_payloads(&writer));
        assert_eq!(root.write_handle(&group).err(), Some(Busy));
        assert_eq!(root.drain(&group).err(), Some(Busy));
        drift.restore();
        ManagedWrite::flush(&mut writer).expect("same pins verified");
    }
    ManagedWrite::detach_payloads(&mut writer).expect("detach");
    assert!(!ManagedWrite::has_payloads(&writer));
    assert_eq!(root.drain(&group).err(), Some(Busy));
    ManagedWrite::close(writer).expect("close base");
    let pending = root.pin_payloads(&group, &files).expect("pending");
    assert_eq!(root.drain(&group).err(), Some(Busy));
    assert_eq!(root.pinned_payloads(), selected.len());
    ManagedPayload::close(pending).expect("cancel transfer");
    assert_eq!(root.pinned_payloads(), 0);
    root.drain(&group).expect("all released").close();
}

#[test]
fn reselection_keeps_the_original_guard_and_reuses_only_requested_objects() {
    let (temp, root) = registered();
    let group = base(&root);
    let guard = temp.path().join(format!(".ito-lease-{}", group.name()));
    let original = fs::read(&guard).expect("immutable guard");
    let mut writer = root.write_handle(&group).expect("metadata writer");
    let [first, other, last] = [file_id(3), file_id(5), file_id(9)];
    let files = root
        .prepare_payloads(&group, &[first, last], None)
        .expect("two files");
    assert_ne!(files[0].artifact.identity, files[1].artifact.identity);
    for file in &files {
        let generated = format!("payload-{:032x}", file.artifact.identity.get());
        assert_eq!(file.artifact.key, generated);
        assert_eq!(file.artifact.target.path, generated);
        assert_eq!(fs::read(path(&temp, &group, file)).expect("empty"), b"");
    }
    let lease = PayloadLease::acquire(&root, group.clone(), files.clone()).expect("pin");
    let (owner, pinned, selected) = lease.verified();
    assert_eq!(owner, profile(1));
    assert!(pinned == &group && selected == files);
    assert_eq!(writer.write_payload(first, b"bad"), Err(Unauthorized));
    writer
        .install_payloads(lease.into_handle())
        .expect("install");
    writer.write_payload(first, b"first").expect("write");
    writer.write_payload(last, b"last").expect("write");
    assert_eq!(writer.write_payload(other, b"bad"), Err(Unauthorized));
    assert_eq!(root.write_handle(&group).err(), Some(Busy));
    assert_eq!(root.reader(&group, 2).err(), Some(OutOfRange));

    let mut next = root
        .prepare_payloads(&group, &[other], None)
        .expect("one new file");
    next.push(files[1].clone());
    let replacement = root.pin_payloads(&group, &next).expect("repin");
    assert_eq!(root.pinned_payloads(), files.len() + next.len());
    writer.install_payloads(replacement).expect("replace");
    assert_eq!(root.pinned_payloads(), next.len());
    assert_eq!(writer.write_payload(first, b"bad"), Err(Unauthorized));
    writer.write_payload(other, b"other").expect("new file");
    writer.write_payload(last, b"+again").expect("same object");
    writer.write_all(0, b"edge").expect("base survives");
    writer.close().expect("flush both groups");
    assert_eq!(root.pinned_payloads(), 0);
    assert_eq!(
        fs::read(path(&temp, &group, &files[0])).expect("retained"),
        b"first"
    );
    assert_eq!(
        fs::read(path(&temp, &group, &next[0])).expect("new"),
        b"other"
    );
    assert_eq!(
        fs::read(path(&temp, &group, &files[1])).expect("reselected"),
        b"last+again"
    );
    assert_eq!(fs::read(guard).expect("same guard"), original);
    root.drain(&group).expect("closed").close();
}

#[test]
fn admission_keeps_only_the_original_group_out_of_drain_across_host_close() {
    let (temp, root) = registered();
    let original = base(&root);
    let mut altered = original.clone();
    altered.artifacts.swap(0, 1);
    assert_eq!(root.guard_payloads(&altered).err(), Some(Unauthorized));
    let guard = root
        .guard_payloads(&original)
        .expect("hold through admission");
    let other = base(&root);
    root.close();
    let next = Root::register(temp.path(), profile(1)).expect("replacement");
    next.drain(&other).expect("unrelated container").close();
    assert_eq!(next.drain(&original).err(), Some(Busy));
    guard.close();
    let drain = next.drain(&original).expect("admission cancelled");
    assert_eq!(next.guard_payloads(&original).err(), Some(Busy));
    drain.close();
}

#[test]
fn pending_pins_survive_host_close_and_an_exclusive_drain_blocks_even_preparation() {
    let (temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(9)], None)
        .expect("new file");
    let pending = root.pin_payloads(&group, &files).expect("in flight");
    root.close();
    let next = Root::register(temp.path(), profile(1)).expect("replacement");
    assert_eq!(next.drain(&group).err(), Some(Busy));
    pending.close().expect("cancel");
    let drain = next.drain(&group).expect("exclusive");
    assert_eq!(next.pin_payloads(&group, &files).err(), Some(Busy));
    assert_eq!(
        next.prepare_payloads(&group, &[file_id(10)], None).err(),
        Some(Busy)
    );
    drain.close();
    let mut writer = WriteHandle::attach(temp.path(), profile(1), &group).expect("original group");
    let pins = next.pin_payloads(&group, &files).expect("same mapping");
    writer.install_payloads(pins).expect("matching writer");
    writer.write_payload(file_id(9), b"again").expect("payload");
    writer.close().expect("close after restart");
    assert_eq!(
        fs::read(path(&temp, &group, &files[0])).expect("data"),
        b"again"
    );
}

#[test]
fn uncommitted_candidates_never_become_a_retry_target_by_name() {
    let (temp, root) = registered();
    let group = base(&root);
    let requested = [file_id(u64::MAX)];
    let unused = root
        .prepare_payloads(&group, &requested, None)
        .expect("candidate");
    let retry = root
        .prepare_payloads(&group, &requested, None)
        .expect("new candidate");
    assert_ne!(unused[0].artifact.identity, retry[0].artifact.identity);
    let mut writer = root.write_handle(&group).expect("owner");
    writer
        .install_payloads(root.pin_payloads(&group, &retry).expect("new pins"))
        .expect("install");
    writer.write_payload(requested[0], b"new").expect("chosen");
    writer.close().expect("close");
    assert_eq!(
        fs::read(path(&temp, &group, &unused[0])).expect("abandoned"),
        b""
    );
    assert_eq!(
        fs::read(path(&temp, &group, &retry[0])).expect("reserved"),
        b"new"
    );
}

#[test]
fn invalid_sets_are_rejected_but_the_open_limit_allows_larger_selections() {
    const CHOSEN: usize = 257;
    let (temp, root) = registered();
    let group = base(&root);
    let count = || {
        fs::read_dir(temp.path().join(group.name()))
            .expect("members")
            .count()
    };
    let before = count();
    let ids: Vec<_> = (1..=CHOSEN as u64 + 1).map(file_id).collect();
    for (missing, error) in [
        (&[][..], OutOfRange),
        (&[file_id(3), file_id(3)], InvalidPlan),
        (&[file_id(3), file_id(2)], InvalidPlan),
    ] {
        assert_eq!(
            root.prepare_payloads(&group, missing, None).err(),
            Some(error)
        );
    }
    assert_eq!(root.pin_payloads(&group, &[]).err(), Some(OutOfRange));
    assert_eq!(count(), before);
    let mut files = root
        .prepare_payloads(&group, &ids[..CHOSEN], None)
        .expect("above the old selection limit");
    assert_eq!(files.len(), CHOSEN);
    assert_eq!(count(), before + CHOSEN);
    let mut writer = root.write_handle(&group).expect("auxiliary handles");
    let pins = root.pin_payloads(&group, &files).expect("all selected");
    writer.install_payloads(pins).expect("full selection");
    writer
        .write_payload(ids[CHOSEN - 1], b"last")
        .expect("last selected");
    writer.close().expect("close full selection");
    let reader = root.read_group(&group, &files).expect("full read group");
    assert_eq!(
        ito_ports::files::ManagedRead::payload_length(&reader, ids[CHOSEN - 1]),
        Ok(4)
    );
    ito_ports::files::ReadHandle::close(reader).expect("release full group");
    // A later selection can add files without funding one handle per claim.
    files.extend(
        root.prepare_payloads(&group, &ids[CHOSEN..], None)
            .expect("additional file"),
    );
    let pins = root.pin_payloads(&group, &files).expect("expanded writer");
    assert!(root.pinned_payloads() <= OPEN_FILES);
    pins.close().expect("release");
    let reader = root
        .read_group(&group, &files)
        .expect("expanded read group");
    assert!(root.pinned_payloads() <= OPEN_FILES);
    ito_ports::files::ReadHandle::close(reader).expect("release");
    root.pin_payloads(&group, &files[1..])
        .expect("new selection")
        .close()
        .expect("close");
}

#[test]
fn fencing_revokes_payload_writes_but_keeps_the_base_and_drain_lock() {
    let (temp, root) = registered();
    let group = base(&root);
    let mut writer = root.write_handle(&group).expect("original owner");
    let id = file_id(3);
    let files = root
        .prepare_payloads(&group, &[id], None)
        .expect("prepared");
    writer
        .install_payloads(root.pin_payloads(&group, &files).expect("pins"))
        .expect("install");
    assert!(writer.has_payloads());
    writer.write_payload(id, b"before").expect("selected");
    writer.detach_payloads().expect("fence");
    writer.detach_payloads().expect("already detached");
    assert!(!writer.has_payloads());
    assert_eq!(writer.write_payload(id, b"late"), Err(Unauthorized));
    assert_eq!(
        fs::read(path(&temp, &group, &files[0])).expect("data"),
        b"before"
    );
    assert_eq!(root.drain(&group).err(), Some(Busy));
    writer
        .write_all(0, b"boundary")
        .expect("auxiliary retained");
    writer.close().expect("closed");
    root.drain(&group).expect("exclusive").close();
}
