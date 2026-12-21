//! The native file budget counts every slot. Only the selection consumes
//! payload pins. A refused load remains inspectable after losing its reply.

use super::*;
use ito_domain::{CreateRejection, Creation};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence},
    files::{MAX_SLOTS, MAX_TARGETS},
    store::StoreFailure,
};

fn metadata(count: usize) -> Vec<u8> {
    let mut bytes = b"d4:infod5:filesl".to_vec();
    for index in 0..count {
        let name = index.to_string();
        bytes.extend(format!("d6:lengthi1e4:pathl{}:{name}ee", name.len()).bytes());
    }
    bytes.extend(b"e4:name4:test12:piece lengthi16384e6:pieces20:12345678901234567890ee");
    bytes
}

#[test]
fn slot_and_selection_limits_are_independent_and_the_overflow_rejection_is_replayable() {
    let t = Trial::new(metadata(MAX_SLOTS), 64);
    assert_eq!(t.manifest.slot_count(), MAX_SLOTS);
    let ids: Vec<_> = (1..=MAX_TARGETS as u64 + 1).map(file).collect();
    assert_eq!(
        SelectionInput::new(t.binding, t.choose(&ids)),
        Err(StoreFailure::OutOfRange)
    );
    let task = t.confirm(&ids[..MAX_TARGETS]);
    assert!(task.selection().is_some());
    t.driver.close().expect("full group");

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = tempfile::tempdir().expect("directory");
    let root = Root::register(dir.path(), host.history.profile).expect("root");
    let target = Target {
        path: "edge".into(),
        kind: FileKind::Boundary,
    };
    let id = host
        .files(&root)
        .create(client.create(1, 2, 3), &[target])
        .expect("file")
        .task;
    let download = host.snapshot(client.scope, id).download();
    let driver = Libtorrent::new(
        host.session,
        host.history,
        download,
        ManifestId::new(1).expect("id"),
        metadata(MAX_SLOTS + 1),
        64,
    )
    .expect("registration");
    let attempt = host
        .delivery(&driver)
        .dispatch_files(id, &root)
        .expect("delivery");
    let Creation::Rejected(number, reason) = host.snapshot(client.scope, id).creation() else {
        panic!("over-budget layout must be refused")
    };
    assert_eq!(number, attempt.number);
    assert_eq!(
        driver.inventory(attempt),
        Ok(CreateEvidence::Rejected(CreateRejection {
            attempt,
            reason
        }))
    );
    driver.close().expect("failed load leaves no session");
}
