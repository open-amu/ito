//! A reader must keep both independent pins visible to whole-file probes
//! without locking the bytes that contain the record or the payload.

#[path = "locks/inheritance.rs"]
mod inheritance;

use std::fs::TryLockError;

use super::*;

#[test]
fn reader_pins_exclude_whole_file_locks_on_the_lease_and_payload() {
    const PIN: u64 = 1 << 62;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let name = group.name();
    let reader = root.reader(&group, 0).expect("reader");
    let paths = [
        temp.path().join(format!(".ito-lease-{name}")),
        temp.path().join(name).join("video"),
    ];
    for path in &paths {
        let probe = File::open(path).expect("independent handle");
        assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));
        assert_eq!(
            handles::lock(&probe, PIN, true)
                .expect_err("reader owns this byte")
                .raw_os_error(),
            Some(ERROR_LOCK_VIOLATION)
        );
        handles::lock(&probe, PIN, false).expect("shared pin");
        handles::lock(&probe, 0, true).expect("record and payload bytes are free");
        handles::lock(&probe, PIN + 1, true).expect("no writer");
    }
    reader.close().expect("release both pins");

    for path in paths {
        let probe = File::open(path).expect("independent handle");
        probe.try_lock().expect("whole file released");
        assert_eq!(root.reader(&group, 0).err(), Some(StoreFailure::Busy));
    }
    root.reader(&group, 0)
        .expect("both whole-file locks released")
        .close()
        .expect("release reader");
    root.close();
    temp.close().expect("all pins released");
}
