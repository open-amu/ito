//! Select only the middle file. Its first and final pieces include
//! unselected neighbors that must remain in the boundary object.

use super::*;
use ito_ports::files::FileStore;
use std::fs;

pub(super) fn metadata() -> Vec<u8> {
    let mut bytes = b"d4:infod5:filesld6:lengthi3e4:pathl1:aee\
        d6:lengthi16384e4:pathl1:beed6:lengthi4e4:pathl1:ceee\
        4:name4:test12:piece lengthi16384e6:pieces40:"
        .to_vec();
    // SHA-1 of "XYZ" + 16,381 'a' bytes, then "aaatail".
    bytes.extend([
        121, 121, 109, 168, 197, 208, 104, 147, 172, 182, 229, 68, 250, 122, 109, 70, 146, 23, 114,
        134,
    ]);
    bytes.extend([
        217, 53, 245, 104, 238, 254, 226, 14, 137, 30, 237, 119, 111, 252, 11, 125, 104, 53, 108,
        62,
    ]);
    bytes.extend(b"ee");
    bytes
}

pub(super) fn different_content() -> Vec<u8> {
    let mut bytes = metadata();
    let last_hash_byte = bytes.len() - 3;
    bytes[last_hash_byte] ^= 1;
    bytes
}

pub(super) fn first() -> Vec<u8> {
    let mut bytes = vec![b'a'; 16384];
    bytes[..3].copy_from_slice(b"XYZ");
    bytes
}

#[test]
fn hash_readback_routes_both_boundaries_and_only_opens_selected_payloads() {
    let t = Trial::new(metadata(), 64);
    let initial = t.snapshot();
    let id = initial.execution().task;
    let group = t.host.store.manifest(t.host.history, id).expect("files");
    let path = t.dir.path().join(group.name());
    assert_eq!(fs::read_dir(&path).expect("base").count(), 2);
    assert_eq!(
        t.driver.submit_piece(&initial, 0, first()),
        Err(DriverError::Unauthorized)
    );
    let task = t.confirm(&[file(2)]);
    assert_eq!(
        t.driver.submit_piece(&initial, 0, first()),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(
        t.driver.submit_piece(&task, 1, vec![0; 8]),
        Err(DriverError::Invalid)
    );
    assert_eq!(t.driver.have(t.binding, 2), Err(DriverError::Invalid));
    t.driver
        .submit_piece(&task, 0, vec![0; 16384])
        .expect("bad piece");
    assert_eq!(t.settle().piece, PieceState::Rejected);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    for (index, data) in [(0, first()), (1, b"aaatail".to_vec())] {
        t.driver.submit_piece(&task, index, data).expect("piece");
        assert_eq!(t.settle().piece, PieceState::Idle);
        assert_eq!(t.driver.have(t.binding, index), Ok(true));
    }
    assert_eq!(
        t.driver.submit_piece(&task, 0, first()),
        Err(DriverError::Invalid)
    );
    let files = fs::read_dir(&path)
        .expect("after")
        .map(|x| x.expect("entry").path())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 3);
    let payload = files
        .iter()
        .find(|p| {
            p.file_name()
                .expect("filename")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("one");
    assert_eq!(fs::read(payload).expect("selected"), vec![b'a'; 16384]);
    let edge = fs::read(path.join("edge")).expect("boundary");
    assert_eq!(&edge[..3], b"XYZ");
    assert!(edge.ends_with(b"tail"));
    assert_eq!(
        fs::metadata(path.join("checkpoint"))
            .expect("untouched")
            .len(),
        0
    );
    t.host
        .service
        .submit(t.client.remove(3, id, task.control_version()))
        .expect("remove");
    assert!(!t.host.files(&t.root).release(id).expect("still live"));
    assert_eq!(t.drive(), Progress::Drained);
    assert!(t.host.files(&t.root).release(id).expect("retired"));
    t.driver.close().expect("join");
}
