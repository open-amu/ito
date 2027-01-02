//! A bad transfer must clear the destination and force a fresh path audit.
//! Even between audits the pinned file cannot be redirected or hard-linked.

use super::*;

#[test]
fn a_short_read_discards_partial_data_and_forces_an_audit_before_the_next_transfer() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(9);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("one file");
    let mut writer = install(&root, &group, &files);
    writer
        .write_payload_at(selected, 0, b"abcd")
        .expect("payload");
    writer.write_boundary_at(0, 0, b"xy").expect("boundary");
    let mut bytes = [0xff; 4];
    assert_eq!(
        writer.read_payload_at(selected, 2, &mut bytes),
        Err(Unavailable)
    );
    assert_eq!(bytes, [0; 4]);
    bytes.fill(0xff);
    assert_eq!(writer.read_boundary_at(0, 1, &mut bytes), Err(Unavailable));
    assert_eq!(bytes, [0; 4]);

    let payload = path(&temp, &group, &files[0]);
    let boundary = temp.path().join(group.name()).join("boundary");
    let payload = Drift::new(&payload, Some(b"1234"));
    let boundary = Drift::new(&boundary, Some(b"56"));
    bytes.fill(0xff);
    assert_eq!(
        writer.read_payload_at(selected, 0, &mut bytes),
        Err(Unauthorized)
    );
    assert_eq!(bytes, [0; 4]);
    assert_eq!(writer.write_boundary_at(0, 0, b"no"), Err(Unauthorized));
    payload.restore();
    boundary.restore();
    writer
        .read_payload_at(selected, 0, &mut bytes)
        .expect("same payload");
    assert_eq!(&bytes, b"abcd");
    writer
        .read_boundary_at(0, 0, &mut bytes[..2])
        .expect("same boundary");
    assert_eq!(&bytes[..2], b"xy");
    writer.close().expect("original objects intact");
}

#[test]
fn retained_reads_require_the_original_paths_even_with_warm_pins() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(5);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("one file");
    let mut writer = install(&root, &group, &files);
    writer
        .write_payload_at(selected, 0, b"ab")
        .expect("payload");
    writer.write_boundary_at(0, 0, b"cd").expect("boundary");
    let payload = Drift::new(&path(&temp, &group, &files[0]), None);
    let boundary = Drift::new(&temp.path().join(group.name()).join("boundary"), None);
    let mut bytes = [0xff; 2];
    writer.invalidate_payload_audit(selected);
    let first = writer.read_payload_at(selected, 0, &mut bytes);
    let payload_bytes = bytes;
    bytes.fill(0xff);
    writer.invalidate_boundary_audit(0);
    let second = writer.read_boundary_at(0, 0, &mut bytes);
    let boundary_bytes = bytes;
    payload.restore();
    writer.invalidate_payload_audit(selected);
    writer
        .read_payload_at(selected, 0, &mut bytes)
        .expect("payload returned");
    assert_eq!(&bytes, b"ab");
    boundary.restore();
    writer.invalidate_boundary_audit(0);
    writer
        .read_boundary_at(0, 0, &mut bytes)
        .expect("boundary returned");
    assert_eq!(&bytes, b"cd");
    writer.close().expect("original group");
    root.drain(&group).expect("no leaked pins").close();
    assert_eq!((first, second), (Err(Unauthorized), Err(Unauthorized)));
    assert_eq!((payload_bytes, boundary_bytes), ([0; 2], [0; 2]));
}

#[test]
fn a_replaced_path_never_redirects_even_a_warm_transfer_and_close_releases_all_pins() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(7);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("one file");
    let mut writer = install(&root, &group, &files);
    writer
        .write_payload_at(selected, 0, b"abcd")
        .expect("warm pin");
    let original = path(&temp, &group, &files[0]);
    let drift = Drift::new(&original, Some(b"foreign"));

    // A scheduled audit might already reject the transfer on a slow host.
    let mut bytes = [0xff; 2];
    match writer.read_payload_at(selected, 1, &mut bytes) {
        Ok(()) => assert_eq!(&bytes, b"bc"),
        Err(error) => {
            assert_eq!(error, Unauthorized);
            assert_eq!(bytes, [0; 2]);
        }
    }
    let expected = match writer.write_payload_at(selected, 1, b"XY") {
        Ok(()) => b"aXYd",
        Err(error) => {
            assert_eq!(error, Unauthorized);
            b"abcd"
        }
    };
    assert_eq!(writer.close(), Err(Unauthorized));
    drift.check(expected);
    root.drain(&group).expect("no leaked pins").close();
}

#[test]
fn a_new_hard_link_blocks_both_directions_before_the_next_path_audit() {
    let (temp, root) = registered();
    let group = base(&root);
    let selected = file_id(5);
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("one file");
    let mut writer = install(&root, &group, &files);
    writer
        .write_payload_at(selected, 0, b"ok")
        .expect("payload");
    writer.write_boundary_at(0, 0, b"go").expect("boundary");
    let payload = temp.path().join("payload-link");
    let boundary = temp.path().join("boundary-link");
    fs::hard_link(path(&temp, &group, &files[0]), &payload).expect("link payload");
    fs::hard_link(temp.path().join(group.name()).join("boundary"), &boundary)
        .expect("link boundary");
    let mut bytes = [0xff; 2];
    assert_eq!(
        writer.read_payload_at(selected, 0, &mut bytes),
        Err(Unauthorized)
    );
    assert_eq!(bytes, [0; 2]);
    assert_eq!(writer.write_boundary_at(0, 0, b"no"), Err(Unauthorized));
    assert_eq!(
        writer.write_payload_at(selected, 0, b"no"),
        Err(Unauthorized)
    );
    bytes.fill(0xff);
    assert_eq!(writer.read_boundary_at(0, 0, &mut bytes), Err(Unauthorized));
    assert_eq!(bytes, [0; 2]);
    assert_eq!(fs::read(&payload).expect("payload"), b"ok");
    assert_eq!(fs::read(&boundary).expect("boundary"), b"go");
    fs::remove_file(payload).expect("unlink payload");
    fs::remove_file(boundary).expect("unlink boundary");
    writer.close().expect("private again");
}

#[test]
fn a_full_or_larger_positioned_transfer_forces_an_audit_before_any_append() {
    const WINDOW: usize = 4 * 1024 * 1024;
    let (temp, root) = registered();
    let selected = file_id(5);
    for count in [WINDOW, WINDOW + 1] {
        let group = base(&root);
        let files = root
            .prepare_payloads(&group, &[selected], None)
            .expect("one file");
        let mut writer = install(&root, &group, &files);
        let mut bytes = vec![0x55; count];
        writer
            .write_payload_at(selected, 0, &bytes)
            .expect("consume payload window");
        writer
            .write_boundary_at(0, 0, &bytes)
            .expect("fill boundary");
        bytes.fill(0);
        writer
            .read_boundary_at(0, 0, &mut bytes)
            .expect("consume boundary window");
        assert!(bytes.iter().all(|&byte| byte == 0x55));
        let payload = path(&temp, &group, &files[0]);
        let boundary = temp.path().join(group.name()).join("boundary");
        let payload = Drift::new(&payload, None);
        let boundary = Drift::new(&boundary, None);
        assert_eq!(writer.write_payload(selected, b"!"), Err(Unauthorized));
        assert!(writer.write_all(0, b"!").is_err());
        payload.check(&bytes);
        boundary.check(&bytes);
        assert!(writer.close().is_err());
        root.drain(&group).expect("pins released").close();
    }
}
