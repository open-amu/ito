//! A cached path audit cannot redirect descriptors. Lost custody of the
//! group lock blocks every new lease even if the data tree looks intact.

use std::{fs, io::Read};

use ito_ports::{files::FileRoot, store::StoreFailure};

use super::{drift::Drift, payload, registered};

#[test]
fn a_warmed_descriptor_never_follows_a_replacement_and_close_reports_drift() {
    let (dir, root) = registered();
    let group = root.prepare(&[payload("item")]).expect("prepare");
    let mut handle = root.write_handle(&group).expect("open");
    let mut reader = root.reader(&group, 0).expect("reader");
    handle.write_all(0, b"ab").expect("first write");
    reader.read_exact(&mut [0]).expect("first read");
    let original = dir.path().join(group.name()).join("item");
    let drift = Drift::new(&original, Some(b"foreign"));
    // A slow runner may have reached the next time audit already.
    let wrote = handle.write_all(0, b"c").is_ok();
    let mut byte = [0];
    if reader.read_exact(&mut byte).is_ok() {
        assert_eq!(&byte, b"b");
    }
    assert!(handle.close().is_err());
    assert!(reader.close().is_err());
    drift.check(if wrote { b"abc" } else { b"ab" });
    root.drain(&group).expect("both released").close();
}

#[test]
fn both_hot_paths_recheck_link_count_without_waiting_for_a_path_audit() {
    let (dir, root) = registered();
    let group = root.prepare(&[payload("item")]).expect("prepare");
    let mut handle = root.write_handle(&group).expect("open");
    let mut reader = root.reader(&group, 0).expect("reader");
    handle.write_all(0, b"ab").expect("first write");
    reader.read_exact(&mut [0]).expect("first read");
    let original = dir.path().join(group.name()).join("item");
    let linked = dir.path().join("alias");
    fs::hard_link(&original, &linked).expect("hard link");
    assert_eq!(handle.write_all(0, b"no"), Err(StoreFailure::Unauthorized));
    assert!(reader.read(&mut [0]).is_err());
    fs::remove_file(&linked).expect("unlink alias");
    let drift = Drift::new(&original, None);
    assert!(handle.write_all(0, b"no").is_err());
    assert!(reader.read(&mut [0]).is_err());
    drift.check(b"ab");
}

#[test]
fn exhausting_the_byte_window_forces_an_audit_on_the_next_operation() {
    let (dir, root) = registered();
    let group = root.prepare(&[payload("item")]).expect("prepare");
    let mut handle = root.write_handle(&group).expect("open");
    let mut reader = root.reader(&group, 0).expect("reader");
    let mut bytes = vec![0; 4 * 1024 * 1024];
    handle.write_all(0, &bytes).expect("fill window");
    reader.read_exact(&mut bytes).expect("consume window");
    let original = dir.path().join(group.name()).join("item");
    let drift = Drift::new(&original, None);
    assert!(handle.write_all(0, b"no").is_err());
    assert!(reader.read(&mut [0]).is_err());
    drift.check(&bytes);
}

#[test]
fn a_missing_or_copied_lock_cannot_split_the_exclusion_domain() {
    let (dir, root) = registered();
    let group = root.prepare(&[payload("item")]).expect("prepare");
    let held = root.reader(&group, 0).expect("pin");
    let lock = dir.path().join(format!(".ito-lease-{}", group.name()));
    let moved = dir.path().join("moved");
    #[cfg(windows)]
    {
        super::windows::pinned(&lock);
        assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
        held.close().expect("intact");
    }
    fs::rename(&lock, &moved).expect("detach lock");
    let blocked = || {
        assert!(root.drain(&group).is_err());
        assert!(root.reader(&group, 0).is_err());
        assert!(root.write_handle(&group).is_err());
    };
    blocked();
    assert!(!lock.exists());
    fs::copy(&moved, &lock).expect("copy same bytes");
    blocked();
    fs::rename(moved, lock).expect("restore lock");
    #[cfg(unix)]
    {
        assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
        held.close().expect("intact");
    }
    root.drain(&group).expect("drain").close();
}
