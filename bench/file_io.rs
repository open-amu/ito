//! Compare descriptor I/O on an ordinary file and a managed payload.
//! Separate diagnostics isolate writeback and the cost of renewing a path audit.

#[path = "file_io/reopen.rs"]
mod reopen;
#[cfg(windows)]
#[path = "file_io/stall.rs"]
mod stall;
#[cfg(windows)]
#[path = "file_io/windows.rs"]
mod windows;
#[path = "file_io/writeback.rs"]
mod writeback;

use std::{
    fs::{self, File},
    io::{Read, Write},
    time::Instant,
};

use ito_fs::Root;
use ito_ports::{
    files::{FileKind, FileRoot, Target},
    store::ProfileId,
};

const BLOCK: usize = 16 * 1024;
const OPERATIONS: usize = 1024;

fn measure(label: &str, mut operation: impl FnMut()) {
    let mut samples = [0.0; 5];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..OPERATIONS {
            operation();
        }
        *sample = start.elapsed().as_secs_f64() * 1e6 / OPERATIONS as f64;
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{label} median {:.2} µs/block, trials {samples:.2?}",
        samples[2]
    );
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("file-reopen")) {
        return reopen::run();
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("windows-writeback") {
        return stall::run();
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("windows-io") {
        return windows::run();
    }
    if std::env::args().nth(1).as_deref() == Some("writeback") {
        return writeback::run();
    }
    let temporary = tempfile::tempdir().expect("temporary directory");
    let path = temporary.path().join("a/b/c/d/e/f/g/h/i/j/k/l/m/n/o");
    fs::create_dir_all(&path).expect("deep path");
    let root = Root::register(&path, ProfileId::new(1).expect("profile")).expect("register");
    let group = root
        .prepare(&[Target {
            path: "data/payload".into(),
            kind: FileKind::Payload,
        }])
        .expect("prepare");
    let mut handle = root.write_handle(&group).expect("open for append");
    let plain = temporary.path().join("plain");
    let mut file = File::options()
        .create_new(true)
        .append(true)
        .open(&plain)
        .expect("ordinary file");
    let payload = [0x41; BLOCK];
    measure("plain append", || file.write_all(&payload).expect("append"));
    measure("managed append", || {
        handle.write_all(0, &payload).expect("append")
    });

    let mut buffer = [0; BLOCK];
    let mut file = File::open(plain).expect("ordinary reader");
    let mut reader = root.reader(&group, 0).expect("read handle");
    measure("plain read", || file.read_exact(&mut buffer).expect("read"));
    measure("managed read", || {
        reader.read_exact(&mut buffer).expect("read")
    });
    assert_eq!(buffer, payload);
    reader.close().expect("reader audit");
    handle.close().expect("flush and audit");
}
