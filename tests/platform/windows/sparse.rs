//! Holes belong only to payloads and boundaries. Physical zeros say
//! nothing about which pieces the driver has verified.

use std::os::windows::fs::MetadataExt;

use ito_ports::files::{FileId, PayloadRoot};

use super::*;

pub(super) fn sparse(path: &Path) -> bool {
    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    path.metadata().expect("created file").file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0
}

#[test]
fn only_new_payloads_and_boundaries_get_sparse_storage() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let targets = [
        ("edge", FileKind::Boundary),
        ("legacy", FileKind::Payload),
        ("control", FileKind::Control),
        ("temporary", FileKind::Temporary),
        ("hidden", FileKind::Hidden),
    ];
    let group = root
        .prepare(&targets.map(|(path, kind)| Target {
            path: path.into(),
            kind,
        }))
        .expect("base");
    let directory = temp.path().join(group.name());
    for (name, _) in targets {
        assert_eq!(
            sparse(&directory.join(name)),
            matches!(name, "edge" | "legacy"),
            "{name}"
        );
    }
    assert!(!sparse(&temp.path().join(".ito-owner")));
    assert!(!sparse(
        &temp.path().join(format!(".ito-lease-{}", group.name()))
    ));

    root.close();
}

#[test]
fn a_new_selection_keeps_the_far_tail_and_zero_gap_across_reopen() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root
        .prepare(&[Target {
            path: "boundary".into(),
            kind: FileKind::Boundary,
        }])
        .expect("base");
    let directory = temp.path().join(group.name());
    let selected = FileId::new(9).expect("file");
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("selection");
    assert!(sparse(&directory.join(&files[0].artifact.target.path)));
    let mut writer = root.write_handle(&group).expect("base stamps");
    writer
        .install_payloads(root.pin_payloads(&group, &files).expect("payload stamp"))
        .expect("install");
    let offset = 3_u64 << 30;
    let tail = [0x5a; 16 * 1024];
    writer
        .write_payload_at(selected, offset, &tail)
        .expect("far write");
    writer.flush().expect("owner flush");
    writer.close().expect("close");

    let mut reader = root.write_handle(&group).expect("reopen base");
    reader
        .install_payloads(root.pin_payloads(&group, &files).expect("reopen payload"))
        .expect("install");
    let mut bytes = [0xff; 16 * 1024];
    reader
        .read_payload_at(selected, offset - bytes.len() as u64, &mut bytes)
        .expect("gap");
    assert_eq!(bytes, [0; 16 * 1024]);
    reader
        .read_payload_at(selected, offset, &mut bytes)
        .expect("data");
    assert_eq!(bytes, tail);
    reader.close().expect("close reopened writer");
}
