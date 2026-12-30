//! Real v1, v2 and hybrid pieces must still verify after removing all
//! discovery fields. The same host vault covers extracted and manual sources.

#[path = "sources/magnet.rs"]
mod magnet;
#[path = "sources/metainfo.rs"]
mod metainfo;
#[path = "sources/verification.rs"]
mod verification;

use super::*;
use ito_contracts::sources::Vault;
use ito_libtorrent::sources::{Magnet, Metainfo};
use ito_ports::{
    files::ManagedDriver,
    sources::{SourceError, SourceKind, SourceStore},
};

const TRACKER: &str = "https://a.invalid/opaque-key/announce?sig=p%2Fv";
const SECOND: &str = "udp://b.invalid:1234/announce";
const SEED: &str = "https://seed.invalid/opaque-key/";

fn string(value: &str) -> String {
    format!("{}:{value}", value.len())
}

fn authenticated(list: &ito_ports::sources::SourceList) -> Vec<u8> {
    let mut bytes = Vec::new();
    list.authenticate(|part| bytes.extend_from_slice(part));
    bytes
}

pub(super) fn enrich(clean: &[u8]) -> Vec<u8> {
    let fallback = string("https://ignored.invalid/secret");
    let tr = string(TRACKER);
    let second = string(SECOND);
    let seed = string(SEED);
    let mut bytes = format!(
        "d8:announce{fallback}13:announce-listll{tr}el{second}{tr}ee7:comment{seed}9:httpseeds{seed}"
    ).into_bytes();
    bytes.extend_from_slice(&clean[1..clean.len() - 1]);
    bytes.extend_from_slice(format!("8:url-listl{seed}ee").as_bytes());
    bytes
}

#[test]
fn sealed_sources_survive_dispatch_while_original_v1_v2_and_hybrid_pieces_verify() {
    use formats::Format;
    for (clean, choice, block) in [
        (pieces::metadata(), file(2), pieces::first()),
        (
            formats::metadata(Format::V2),
            file(1),
            formats::first_piece(),
        ),
        (
            formats::metadata(Format::Hybrid),
            file(1),
            formats::first_piece(),
        ),
    ] {
        let raw = enrich(&clean);
        let (info, list) = Metainfo::extract(&raw).expect("extract");
        assert!(!info.is_private());
        assert!(!format!("{list:?}").contains("opaque-key"));
        let content_id = info.metainfo_bytes().content_id();
        let expected_layout = info
            .layout(ManifestId::new(71).expect("layout"))
            .expect("no slot needed");
        assert_eq!(info.metainfo_bytes().bytes(), clean);
        assert_eq!(
            list.entries()
                .iter()
                .map(|e| (e.kind(), e.tier(), e.value()))
                .collect::<Vec<_>>(),
            [
                (SourceKind::Tracker, 0, TRACKER),
                (SourceKind::Tracker, 1, SECOND),
                (SourceKind::HttpSeed, 0, SEED),
                (SourceKind::WebSeed, 0, SEED)
            ]
        );
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let dir = ManagedDir::new().expect("test directory");
        let root = Root::register(dir.path(), host.history.profile).expect("root");
        let vault = Vault::default();
        let receipt = host
            .files(&root)
            .sources(&vault)
            .create_with_metainfo(
                client.create(1, 2, 3),
                &targets(),
                &list,
                info.metainfo_bytes(),
            )
            .expect("atomic admission");
        let task = host.snapshot(client.scope, receipt.task);
        assert!(matches!(
            Libtorrent::<WriteHandle>::new(
                task.execution().session,
                host.history,
                task.download(),
                ManifestId::new(71).expect("layout"),
                raw,
                64
            ),
            Err(DriverError::Invalid)
        ));
        let driver = register(&host, &task, &info.into_bytes(), 64);
        assert_eq!(driver.content_id(), Some(content_id));
        let (binding, manifest) = dispatch(&host, &driver, &root, client, receipt.task);
        assert_eq!(manifest, expected_layout);
        let t = Trial {
            driver,
            binding,
            manifest,
            host,
            client,
            root,
            dir,
            db,
        };
        let set = t
            .host
            .store
            .load_sources(t.client.scope, receipt.task)
            .expect("read")
            .expect("sources");
        vault.verify(&set, &list);
        let selected = t.confirm(&[choice]);
        t.driver
            .submit_piece(&selected, 0, block)
            .expect("transfer");
        let state = t.settle();
        assert_eq!(state.network_bytes, 0);
        assert_eq!(state.piece, PieceState::Idle);
        assert_eq!(t.driver.have(binding, 0), Ok(true));
        t.driver.close().expect("close");
    }
}
