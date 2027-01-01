//! A direct reader must exclude writers as well as release, including after host exit.

use super::*;
use ito_ports::{
    files::{ManagedRead, ReadHandle},
    store::StoreFailure::Unavailable,
};

#[test]
fn a_read_group_blocks_a_new_writer_until_the_last_reader_closes_or_drops() {
    let (temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(3)], None)
        .expect("file");
    let first = root.read_group(&group, &files).expect("reader");
    let second = root.read_group(&group, &files).expect("shared reader");
    assert_eq!(root.pinned_payloads(), 2 * files.len());
    let third = root.read_group(&group, &files).expect("temporary reader");
    assert_eq!(root.pinned_payloads(), 3 * files.len());
    drop(third);
    assert_eq!(root.pinned_payloads(), 2 * files.len());
    assert_eq!(root.write_handle(&group).err(), Some(Busy));
    assert_eq!(root.drain(&group).err(), Some(Busy));
    root.close();
    let next = Root::register(temp.path(), profile(1)).expect("new host");
    first.close().expect("audited");
    assert_eq!(next.write_handle(&group).err(), Some(Busy));
    assert_eq!(next.drain(&group).err(), Some(Busy));
    assert_eq!(
        WriteHandle::attach(temp.path(), profile(1), &group).err(),
        Some(Busy)
    );
    drop(second);
    next.write_handle(&group)
        .expect("writer")
        .close()
        .expect("sync");
    next.drain(&group).expect("drain").close();
}

#[test]
fn an_existing_writer_or_drain_blocks_a_read_group_but_selection_still_works() {
    let (_temp, root) = registered();
    let group = base(&root);
    let mut writer = root.write_handle(&group).expect("writer");
    let files = root
        .prepare_payloads(&group, &[file_id(4)], None)
        .expect("prepare");
    let pins = root.pin_payloads(&group, &files).expect("selection");
    assert_eq!(root.read_group(&group, &files).err(), Some(Busy));
    writer.install_payloads(pins).expect("install");
    assert_eq!(root.read_group(&group, &files).err(), Some(Busy));
    writer.close().expect("close");
    let drain = root.drain(&group).expect("exclusive");
    assert_eq!(root.read_group(&group, &files).err(), Some(Busy));
    drain.close();
    root.read_group(&group, &files)
        .expect("reader")
        .close()
        .expect("release");
}

#[test]
fn only_selected_ids_and_boundary_ordinals_allow_exact_random_access() {
    let (_temp, root) = registered();
    let group = base(&root);
    let [first, empty, other] = [file_id(3), file_id(5), file_id(9)];
    let files = root
        .prepare_payloads(&group, &[first, empty, other], None)
        .expect("files");
    let mut writer = root.write_handle(&group).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&group, &files).expect("pins"))
        .expect("install");
    writer
        .write_payload_at(first, 0, b"abcde")
        .expect("payload");
    writer.write_boundary_at(0, 1 << 20, b"end").expect("edge");
    writer.close().expect("sync");
    let mut reader = root.read_group(&group, &files[..2]).expect("reader");
    assert_eq!(reader.payload_length(first), Ok(5));
    assert_eq!(reader.payload_length(empty), Ok(0));
    assert_eq!(reader.payload_length(other), Err(Unauthorized));
    assert_eq!(reader.boundary_length(0), Ok((1 << 20) + 3));
    assert_eq!(reader.boundary_length(1), Err(Unauthorized));
    assert_eq!(reader.boundary_length(usize::MAX), Err(OutOfRange));
    let mut bytes = [0; 3];
    for (offset, expected) in [(2, b"cde"), (0, b"abc")] {
        reader
            .read_payload_at(first, offset, &mut bytes)
            .expect("payload");
        assert_eq!(&bytes, expected);
    }
    reader
        .read_boundary_at(0, 1 << 20, &mut bytes)
        .expect("boundary");
    assert_eq!(&bytes, b"end");
    for (file, offset, error) in [
        (first, 3, Unavailable),
        (empty, 0, Unavailable),
        (other, 0, Unauthorized),
        (first, i64::MAX as u64 - 2, OutOfRange),
        (first, u64::MAX, OutOfRange),
    ] {
        bytes.fill(0xff);
        assert_eq!(reader.read_payload_at(file, offset, &mut bytes), Err(error));
        assert_eq!(bytes, [0; 3]);
    }
    for (index, offset, error) in [
        (1, 0, Unauthorized),
        (2, 0, OutOfRange),
        (0, (1 << 20) + 1, Unavailable),
        (0, u64::MAX, OutOfRange),
    ] {
        bytes.fill(0xff);
        assert_eq!(
            reader.read_boundary_at(index, offset, &mut bytes),
            Err(error)
        );
        assert_eq!(bytes, [0; 3]);
    }
    assert_eq!(reader.read_payload_at(first, 0, &mut []), Err(OutOfRange));
    assert_eq!(reader.read_boundary_at(0, 0, &mut []), Err(OutOfRange));
    reader.close().expect("final audit");
}

#[test]
fn even_a_warm_read_and_close_refuse_path_drift_and_relinquish_every_lock() {
    let (temp, root) = registered();
    let group = base(&root);
    let id = file_id(1);
    let files = root.prepare_payloads(&group, &[id], None).expect("file");
    let payload = path(&temp, &group, &files[0]);
    let boundary = temp.path().join(group.name()).join("boundary");
    let control = temp.path().join(group.name()).join("meta/control");
    fs::write(&payload, b"a").expect("payload");
    fs::write(&boundary, b"b").expect("boundary");
    for member in [&payload, &boundary, &control] {
        let mut reader = root.read_group(&group, &files).expect("reader");
        let mut byte = [0];
        reader
            .read_payload_at(id, 0, &mut byte)
            .expect("warm payload");
        reader
            .read_boundary_at(0, 0, &mut byte)
            .expect("warm boundary");
        let drift = Drift::new(member, Some(b"x"));
        assert!(!reader.is_lease_pending());
        assert_eq!(reader.check_pins(), Err(Unauthorized));
        if member == &payload {
            assert_eq!(reader.payload_length(id), Err(Unauthorized));
            assert_eq!(reader.read_payload_at(id, 0, &mut byte), Err(Unauthorized));
            assert_eq!(byte, [0]);
        }
        if member == &boundary {
            assert_eq!(reader.boundary_length(0), Err(Unauthorized));
            assert_eq!(reader.read_boundary_at(0, 0, &mut byte), Err(Unauthorized));
            assert_eq!(byte, [0]);
        }
        assert_eq!(reader.close(), Err(Unauthorized));
        assert_eq!(root.read_group(&group, &files).err(), Some(Unauthorized));
        root.drain(&group).expect("pins gone after failure").close();
        drift.restore();
    }
}

#[test]
fn forged_or_out_of_order_payloads_cannot_leave_a_partial_group() {
    let (_temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(1), file_id(2)], None)
        .expect("files");
    assert_eq!(root.read_group(&group, &[]).err(), Some(OutOfRange));
    let mut altered = files.clone();
    altered.reverse();
    assert_eq!(root.read_group(&group, &altered).err(), Some(InvalidPlan));
    altered = files.clone();
    altered[1].file_id = file_id(3);
    assert_eq!(root.read_group(&group, &altered).err(), Some(Unauthorized));
    root.drain(&group).expect("first pin released").close();
}

#[test]
fn a_missing_file_under_the_original_root_denies_read_access_without_recreating_it() {
    let (temp, root) = registered();
    let group = base(&root);
    let files = root
        .prepare_payloads(&group, &[file_id(2)], None)
        .expect("file");
    let saved = temp.path().join("saved");
    for member in [
        path(&temp, &group, &files[0]),
        temp.path().join(group.name()).join("boundary"),
    ] {
        fs::rename(&member, &saved).expect("move file");
        assert_eq!(root.read_group(&group, &files).err(), Some(Unauthorized));
        assert!(!member.exists());
        root.drain(&group).expect("no leaked pin").close();
        fs::rename(&saved, member).expect("restore");
    }
}
