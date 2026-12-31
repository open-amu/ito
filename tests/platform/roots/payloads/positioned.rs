//! Offset transfers must use the active group's own descriptor and leave
//! ordinary appends at EOF even after overlapping writes and reinstallation.

#[path = "positioned/audit.rs"]
mod audit;

use super::*;
use ito_ports::store::StoreFailure::Unavailable;

fn install(root: &Root, group: &Manifest, files: &[Payload]) -> WriteHandle {
    let mut owner = root.write_handle(group).expect("exclusive writer");
    owner
        .install_payloads(root.pin_payloads(group, files).expect("pinned"))
        .expect("installed");
    owner
}

#[test]
fn out_of_order_and_overlapping_transfers_use_the_requested_offsets_and_append_at_eof() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(u64::MAX);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("payload");
    let mut writer = install(&root, &group, &files);
    writer
        .write_payload_at(selected, 6, b"gh")
        .expect("tail first");
    let mut bytes = [0xff; 8];
    writer
        .read_payload_at(selected, 0, &mut bytes)
        .expect("physical bytes");
    // Physical zeros cannot prove a driver has written the first six bytes.
    assert_eq!(&bytes, b"\0\0\0\0\0\0gh");
    writer
        .write_payload_at(selected, 2, b"cdef")
        .expect("middle");
    writer.write_payload_at(selected, 0, b"ab").expect("start");
    writer
        .write_payload_at(selected, 3, b"DEF")
        .expect("overlap");
    writer.write_payload(selected, b"+").expect("append");
    writer
        .read_payload_at(selected, 1, &mut bytes)
        .expect("suffix");
    assert_eq!(&bytes, b"bcDEFgh+");

    writer.write_all(0, b"1234").expect("boundary prefix");
    writer.write_boundary_at(0, 4, b"567").expect("tail");
    writer.write_boundary_at(0, 2, b"X").expect("overwrite");
    writer.write_all(0, b"8").expect("append");
    writer
        .read_boundary_at(0, 0, &mut bytes)
        .expect("boundary read");
    assert_eq!(&bytes, b"12X45678");
    writer.close().expect("audit both files");

    let mut next = install(&root, &group, &files);
    next.write_payload(selected, b"").expect("empty append");
    next.write_all(0, b"").expect("empty append");
    next.write_payload(selected, b"!")
        .expect("append to retained data");
    next.write_all(0, b"!").expect("append retained boundary");
    next.close().expect("flush");
    assert_eq!(
        fs::read(path(&temp, &group, &files[0])).expect("data"),
        b"abcDEFgh+!"
    );
    assert_eq!(
        fs::read(temp.path().join(group.name()).join("boundary")).expect("edge"),
        b"12X45678!"
    );
}

fn assert_revoked(writer: &mut WriteHandle, selected: FileId) {
    let mut bytes = [0xff; 2];
    assert_eq!(
        writer.read_payload_at(selected, 0, &mut bytes),
        Err(Unauthorized)
    );
    assert_eq!(bytes, [0; 2]);
    assert_eq!(
        writer.write_payload_at(selected, 0, b"no"),
        Err(Unauthorized)
    );
}

#[test]
fn only_installed_file_ids_can_be_addressed_and_reselection_revokes_both_operations() {
    let (temp, root) = registered();
    let group = base(&root);
    let [first, second, last] = [file_id(5), file_id(7), file_id(9)];
    let files = root
        .prepare_payloads(&group, &[first, second, last], None)
        .expect("targets");
    let mut writer = root.write_handle(&group).expect("base writer");
    let pins = root.pin_payloads(&group, &files[..2]).expect("pending");
    assert_revoked(&mut writer, first);
    writer.install_payloads(pins).expect("first two");
    assert_revoked(&mut writer, last);
    writer.write_payload_at(first, 0, b"aa").expect("first");
    writer.write_payload_at(second, 0, b"bb").expect("second");
    writer
        .install_payloads(root.pin_payloads(&group, &files[1..]).expect("next"))
        .expect("last two");
    assert_revoked(&mut writer, first);
    let mut bytes = [0; 2];
    writer
        .read_payload_at(second, 0, &mut bytes)
        .expect("retained");
    assert_eq!(&bytes, b"bb");
    writer.write_payload_at(last, 0, b"cc").expect("new member");
    writer.detach_payloads().expect("fence");
    for selected in [first, second, last] {
        assert_revoked(&mut writer, selected);
    }
    writer
        .write_boundary_at(0, 0, b"ok")
        .expect("base still held");
    assert_eq!(root.drain(&group).err(), Some(Busy));
    writer.close().expect("close");
    for (file, expected) in files.iter().zip([b"aa", b"bb", b"cc"]) {
        assert_eq!(
            fs::read(path(&temp, &group, file)).expect("retained"),
            expected
        );
    }
    root.drain(&group).expect("all groups closed").close();
}

#[test]
fn only_boundary_ordinals_allow_base_readback_and_positioned_overwrite() {
    let (temp, root) = registered();
    let targets = [
        payload("payload"),
        Target {
            path: "control".into(),
            kind: FileKind::Control,
        },
        Target {
            path: "hidden".into(),
            kind: FileKind::Hidden,
        },
        Target {
            path: "temp".into(),
            kind: FileKind::Temporary,
        },
        Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        },
    ];
    let group = root.prepare(&targets).expect("all roles");
    let mut writer = root.write_handle(&group).expect("writer");
    assert_revoked(&mut writer, file_id(1));
    let mut bytes = [0; 2];
    for index in 0..4 {
        writer.write_all(index, b"keep").expect("appendable");
        bytes.fill(0xff);
        assert_eq!(
            writer.read_boundary_at(index, 0, &mut bytes),
            Err(Unauthorized)
        );
        assert_eq!(bytes, [0; 2]);
        assert_eq!(writer.write_boundary_at(index, 0, b"no"), Err(Unauthorized));
        writer.write_all(index, b"+").expect("append again");
    }
    writer.write_boundary_at(4, 0, b"ok").expect("boundary");
    writer.read_boundary_at(4, 0, &mut bytes).expect("read");
    assert_eq!(&bytes, b"ok");
    assert_eq!(writer.read_boundary_at(5, 0, &mut bytes), Err(OutOfRange));
    assert_eq!(bytes, [0; 2]);
    assert_eq!(
        writer.write_boundary_at(usize::MAX, 0, b"no"),
        Err(OutOfRange)
    );
    writer.close().expect("closed");
    for target in &targets[..4] {
        let location = temp.path().join(group.name()).join(&target.path);
        assert_eq!(fs::read(location).expect("append only"), b"keep+");
    }
}

#[test]
fn invalid_intervals_never_touch_the_file_or_expose_previous_read_data() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(42);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("one file");
    let mut writer = install(&root, &group, &files);
    writer.write_payload(selected, b"ab").expect("original");
    writer.write_all(0, b"cd").expect("boundary");
    let limit = i64::MAX as u64;
    for (offset, size) in [
        (0, 0),
        (limit - 1, 2),
        (limit, 1),
        (limit + 1, 1),
        (u64::MAX, 2),
    ] {
        let mut bytes = vec![0xff; size];
        assert_eq!(
            writer.write_payload_at(selected, offset, &bytes),
            Err(OutOfRange)
        );
        assert_eq!(writer.write_boundary_at(0, offset, &bytes), Err(OutOfRange));
        assert_eq!(
            writer.read_payload_at(selected, offset, &mut bytes),
            Err(OutOfRange)
        );
        assert_eq!(bytes, vec![0; size]);
        bytes.fill(0xff);
        assert_eq!(
            writer.read_boundary_at(0, offset, &mut bytes),
            Err(OutOfRange)
        );
        assert_eq!(bytes, vec![0; size]);
    }
    // An exact signed endpoint is representable, but beyond this file's EOF.
    assert_eq!(
        writer.read_payload_at(selected, limit - 1, &mut [0]),
        Err(Unavailable)
    );
    writer.close().expect("close");
    assert_eq!(
        fs::read(path(&temp, &group, &files[0])).expect("data"),
        b"ab"
    );
    assert_eq!(
        fs::read(temp.path().join(group.name()).join("boundary")).expect("edge"),
        b"cd"
    );
}
