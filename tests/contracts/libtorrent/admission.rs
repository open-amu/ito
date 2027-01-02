//! The native layout counts every slot. Only the selection consumes
//! payload pins. A refused load remains inspectable after losing its reply.

use super::*;
use ito_domain::{CreateRejection, Creation};
use ito_libtorrent::sources::Metainfo;
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence},
    sources::{ContentId, MetainfoLayout, SourceError},
};

pub(super) fn metadata(count: usize) -> Vec<u8> {
    let mut bytes = b"d4:infod5:filesl".to_vec();
    for index in 0..count {
        let name = index.to_string();
        bytes.extend(format!("d6:lengthi1e4:pathl{}:{name}ee", name.len()).bytes());
    }
    bytes.extend(b"e4:name4:test12:piece lengthi16384e6:pieces20:12345678901234567890ee");
    bytes
}

#[test]
fn missing_required_piece_layers_preserve_identity_but_block_registration_and_supply() {
    let mut bytes = b"d4:infod9:file treed1:yd0:d6:lengthi32768e11:pieces root32:".to_vec();
    bytes.extend([b'r'; 32]);
    bytes.extend_from_slice(b"eee12:meta versioni2e4:name1:x12:piece lengthi16384eee");
    let (info, _) = Metainfo::extract(&bytes).expect("v2 identity");
    let manifest = ManifestId::new(71).expect("layout");
    assert!(matches!(
        info.metainfo_bytes().content_id(),
        ContentId::V2(_)
    ));
    assert_eq!(info.layout(manifest).expect("layout").piece_count(), 2);
    assert!(!info.has_required_piece_layers());

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = ManagedDir::new().expect("directory");
    let root = Root::register(dir.path(), host.history.profile).expect("root");
    let receipt = host
        .files(&root)
        .create_with_metainfo(client.create(1, 2, 3), &targets(), info.metainfo_bytes())
        .expect("identity recorded");
    let task = host.snapshot(client.scope, receipt.task);
    let before = db.totals();
    let rejected = wait(|| {
        match Libtorrent::<WriteHandle>::new(
            task.execution().session,
            host.history,
            task.download(),
            manifest,
            bytes.clone(),
            64,
        ) {
            Err(DriverError::Pending) => None,
            result => Some(result.err()),
        }
    });
    assert_eq!(rejected, Some(DriverError::Invalid));
    assert_eq!(
        info.for_manifest(manifest).err(),
        Some(SourceError::Invalid)
    );
    assert_eq!(host.snapshot(client.scope, receipt.task), task);
    assert_eq!(db.totals(), before);
}

#[test]
fn slots_and_selections_span_pages_and_malformed_layout_rejection_is_replayable() {
    let t = Trial::new(metadata(8193), 64);
    assert_eq!(t.manifest.slot_count(), 8193);
    let mut ids: Vec<_> = (1..=256).map(file).collect();
    ids.push(file(8193));
    SelectionInput::new(t.binding, t.choose(&ids)).expect("multi-page group");
    let task = t.confirm(&ids);
    assert!(task.selection().is_some());
    t.driver.close().expect("full group");

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = ManagedDir::new().expect("directory");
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
    let task = host.snapshot(client.scope, id);
    let driver = register(&host, &task, &metadata(16385), 64);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(id, &root)
        .expect("delivery");
    let Creation::Rejected(number, reason) = host.snapshot(client.scope, id).creation() else {
        panic!("layout with only one of two required hashes must be refused")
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
