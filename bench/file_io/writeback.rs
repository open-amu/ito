//! Prime a wide set of dirty regions with single pages. Then measure
//! full-piece writes and mandatory readback without writing a 2 GiB prefix.

use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{FileId, FileKind, FileRoot, PayloadRoot, Target},
    store::ProfileId,
};
use std::time::Instant;

const MIB: usize = 1 << 20;
const FILE: FileId = FileId::new(1).expect("one selected file");

fn exercise(
    writer: &mut WriteHandle,
    positions: impl Iterator<Item = u64>,
    size: usize,
) -> Vec<u128> {
    let mut data = vec![0x65; size];
    let mut read = vec![0; size];
    let mut times = Vec::with_capacity(positions.size_hint().0);
    for offset in positions {
        data[..8].copy_from_slice(&offset.to_le_bytes());
        let start = Instant::now();
        writer.write_payload_at(FILE, offset, &data).expect("write");
        writer
            .read_payload_at(FILE, offset, &mut read)
            .expect("read");
        times.push(start.elapsed().as_nanos());
        assert_eq!(data, read);
    }
    times
}

pub(super) fn run() {
    let temporary = tempfile::tempdir().expect("private directory");
    let root =
        Root::register(temporary.path(), ProfileId::new(1).expect("profile")).expect("register");
    let group = root
        .prepare(&[Target {
            path: "control".into(),
            kind: FileKind::Control,
        }])
        .expect("base");
    let mut writer = root.write_handle(&group).expect("writer");
    let guard = root.guard_payloads(&group).expect("reserve");
    let payloads = root
        .prepare_payloads(&group, &[FILE], None)
        .expect("selection");
    writer
        .install_payloads(root.pin_payloads(&group, &payloads).expect("pins"))
        .expect("install");
    drop(guard);

    // Odd multipliers permute these power-of-two ranges without duplicates.
    let sparse = (0..8192_u64).map(|i| (i.checked_mul(4051).expect("bounded") % 8192) << 18);
    let dense = (0..64_u64).map(|i| (1 << 31) | ((i.checked_mul(37).expect("bounded") % 64) << 25));
    let pages = exercise(&mut writer, sparse, 16 << 10);
    let pieces = exercise(&mut writer, dense, MIB);
    let start = Instant::now();
    writer.close().expect("sync and audit");
    let close = start.elapsed().as_nanos();
    println!(
        "{{\"diagnostic_only\":true,\"page_ns\":{pages:?},\"piece_ns\":{pieces:?},\"close_ns\":{close}}}"
    );
}
