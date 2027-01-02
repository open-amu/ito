//! Retiring a selection must release every data handle, including any
//! independent writeback open that the group lock alone cannot detect.

use std::io::Read;

use ito_ports::files::{FileId, PayloadRoot};

use super::*;

fn check_released(path: &Path, expected: &[u8]) {
    let mut file = File::options()
        .read(true)
        .share_mode(0)
        .open(path)
        .expect("exclusive access after retirement");
    let mut bytes = vec![0; expected.len()];
    file.read_exact(&mut bytes).expect("complete file");
    assert!(bytes.as_slice() == expected);
    assert_eq!(file.read(&mut [0]).expect("EOF"), 0);
}

#[test]
fn crossing_a_batch_keeps_each_file_intact_and_releases_it_on_reselection_detach_or_close() {
    const SPLIT: usize = 8 * 1024 * 1024 - 1;
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    let directory = temp.path().join(group.name());
    let first = FileId::new(1).expect("first");
    let next = FileId::new(2).expect("next");
    let files = root
        .prepare_payloads(&group, &[first, next], None)
        .expect("members");
    let mut writer = root.write_handle(&group).expect("owner");
    let pins = root.pin_payloads(&group, &files[..1]).expect("first pin");
    writer.install_payloads(pins).expect("first selection");

    let mut data = vec![0x31; SPLIT + 4];
    data[SPLIT..].copy_from_slice(b"tail");
    writer
        .write_payload_at(first, 0, &data[..SPLIT])
        .expect("one byte short");
    writer.write_boundary_at(0, 0, b"edge").expect("prefix");
    writer
        .write_payload_at(first, SPLIT as u64, &data[SPLIT..])
        .expect("cross the batch");
    let pins = root.pin_payloads(&group, &files[1..]).expect("next pin");
    writer.install_payloads(pins).expect("replace selection");
    assert_eq!(
        writer.write_payload_at(first, 0, b"no"),
        Err(StoreFailure::Unauthorized)
    );
    check_released(&directory.join(&files[0].artifact.target.path), &data);

    data.fill(0x32);
    writer.write_payload_at(next, 0, &data).expect("next file");
    writer.write_boundary_at(0, 4, b"!").expect("edge suffix");
    writer.flush().expect("checkpoint both groups");
    data.fill(0);
    writer.read_payload_at(next, 0, &mut data).expect("payload");
    assert!(data.iter().all(|&byte| byte == 0x32));
    let mut prefix = [0; 5];
    writer.read_boundary_at(0, 0, &mut prefix).expect("edge");
    assert_eq!(&prefix, b"edge!");
    data.fill(0x33);
    writer
        .write_payload_at(next, 0, &data)
        .expect("batch before detach");
    writer.detach_payloads().expect("retire selection");
    check_released(&directory.join(&files[1].artifact.target.path), &data);
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    data.fill(0x34);
    writer
        .write_boundary_at(0, 0, &data)
        .expect("batch on retained base");
    writer.close().expect("close after another batch");
    check_released(&directory.join("edge"), &data);
    root.drain(&group).expect("all groups retired").close();

    let mut reopened = root.write_handle(&group).expect("reopen base");
    let pins = root.pin_payloads(&group, &files).expect("reopen members");
    reopened.install_payloads(pins).expect("both members");
    let mut tail = [0; 4];
    reopened
        .read_payload_at(first, SPLIT as u64, &mut tail)
        .expect("original tail");
    assert_eq!(&tail, b"tail");
    reopened.close().expect("release writer");
    root.close();
    temp.close().expect("no leaked handles");
}
