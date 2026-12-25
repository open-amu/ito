//! One disposable arm of the Windows file diagnostic. Wait for the parent
//! to pin the process counters before writing. Emit samples only after cleanup.

use super::{BLOCK, OPERATIONS};
use ito_fs::Root;
use ito_ports::{
    files::{FileKind, FileRoot, Target},
    store::ProfileId,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Instant,
};

struct Samples {
    append_ns: Vec<u128>,
    read_ns: Vec<u128>,
    close_ns: u128,
}

fn block(index: usize) -> [u8; BLOCK] {
    let mut data = [0x41; BLOCK];
    data[..8].copy_from_slice(&(index as u64).to_le_bytes());
    data
}

fn append(mut operation: impl FnMut(&[u8])) -> Vec<u128> {
    let mut times = Vec::with_capacity(OPERATIONS);
    for index in 0..OPERATIONS {
        let data = block(index);
        let start = Instant::now();
        operation(&data);
        times.push(start.elapsed().as_nanos());
    }
    times
}

fn read(reader: &mut impl Read) -> Vec<u128> {
    let mut times = Vec::with_capacity(OPERATIONS);
    for index in 0..OPERATIONS {
        let mut buffer = [0; BLOCK];
        let start = Instant::now();
        reader.read_exact(&mut buffer).expect("read block");
        times.push(start.elapsed().as_nanos());
        assert!(buffer == block(index), "incorrect block or byte order");
    }
    times
}

fn plain(parent: &Path) -> Samples {
    let path = parent.join("payload");
    let mut writer = File::options()
        .create_new(true)
        .append(true)
        .open(&path)
        .expect("new payload");
    let append_ns = append(|data| writer.write_all(data).expect("append"));
    let mut reader = File::open(path).expect("open reader");
    let read_ns = read(&mut reader);
    let start = Instant::now();
    drop(reader);
    writer.sync_all().expect("flush payload");
    drop(writer);
    Samples {
        append_ns,
        read_ns,
        close_ns: start.elapsed().as_nanos(),
    }
}

fn managed(parent: &Path) -> Samples {
    let profile = ProfileId::new(1).expect("profile");
    let root = Root::create_and_register(&parent.join("private"), profile).expect("private root");
    let group = root
        .prepare(&[Target {
            path: "payload".into(),
            kind: FileKind::Payload,
        }])
        .expect("prepare");
    let mut writer = root.write_handle(&group).expect("writer");
    let append_ns = append(|data| writer.write_all(0, data).expect("append"));
    let mut reader = root.reader(&group, 0).expect("reader");
    let read_ns = read(&mut reader);
    let start = Instant::now();
    reader.close().expect("reader audit");
    writer.close().expect("flush and audit");
    let close_ns = start.elapsed().as_nanos();
    root.close();
    Samples {
        append_ns,
        read_ns,
        close_ns,
    }
}

pub(super) fn run() {
    let mut request = String::new();
    io::stdin().read_line(&mut request).expect("diagnostic arm");
    let arm = request.trim_end();
    let temporary =
        tempfile::tempdir_in(std::env::current_dir().expect("scratch")).expect("fixture");
    let samples = match arm {
        "plain" => plain(temporary.path()),
        "managed" => managed(temporary.path()),
        _ => panic!("unknown diagnostic arm"),
    };
    temporary.close().expect("release all pins");
    println!(
        "{{\"arm\":\"{arm}\",\"block_bytes\":{BLOCK},\"append_ns\":{:?},\"read_ns\":{:?},\"close_ns\":{}}}",
        samples.append_ns, samples.read_ns, samples.close_ns
    );
}
