//! The parent may kill this host either inside the keychain or after
//! an independently readable commit. Neither barrier transmits credentials.

use ito_contracts::{
    Host, managed,
    sources::{Step, Vault},
};
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
use ito_ports::acceptance::EngineService;
use ito_ports::sources::{MetadataInput, MetadataStore, SourceKind, SourceList, SourceStore};
use std::{io, path::Path};

use super::{engine, send};

fn command() -> String {
    io::stdin().lines().next().expect("pipe").expect("command")
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let client = engine::client(&host, &command());
    let root = ito_contracts::crash::register_after_kill(
        &path.with_extension("files"),
        host.history.profile,
    );
    let vault = Vault::with_gate(|step| {
        if step == Step::Seal(2) {
            send("sealing");
            assert_eq!(command(), "commit");
        }
        Ok(())
    });
    let mut list = SourceList::new();
    list.push(
        SourceKind::Tracker,
        0,
        "https://tracker.example/announce?passkey=fixture-marker",
    )
    .expect("tracker");
    list.push(SourceKind::ExplicitPeer, 0, "192.0.2.5:1234")
        .expect("peer");
    let receipt = host
        .files(&root)
        .sources(&vault)
        .create(client.create(10, 20, 30), &managed::targets(), &list)
        .expect("accepted");
    let stored = host
        .store
        .load_sources(client.scope, receipt.task)
        .expect("read committed group")
        .expect("attachment");
    vault.verify(&stored, &list);
    send("committed");
    // Drop the stdin lock before a second keychain barrier reads its command.
    let next = io::stdin().lines().next();
    if let Some(line) = next {
        let line = line.expect("command");
        if line == "supplement" {
            let (_writer, binding) = managed::bind(&host, client, &root, receipt);
            let manifest = FileManifest::new(
                ManifestId::new(8).expect("manifest"),
                4,
                &[LayoutEntry::Payload {
                    file_id: FileId::new(1).expect("file"),
                    bytes: 5,
                }],
            )
            .expect("layout");
            let input =
                MetadataInput::new(binding, stored.binding().source, manifest).expect("input");
            let mut late = SourceList::new();
            late.push(SourceKind::Tracker, 0, "https://late.example/announce")
                .expect("tracker");
            late.push(SourceKind::WebSeed, 0, "https://seed.example/")
                .expect("web seed");
            host.files(&root)
                .sources(&vault)
                .supplement(client.scope, input, &late)
                .expect("supplement");
            let saved = host
                .store
                .load_metadata_sources(client.scope, receipt.task)
                .expect("read")
                .expect("metadata");
            vault.verify_metadata(&saved, &late);
            send("supplemented");
            assert!(io::stdin().lines().next().is_none());
            return;
        }
        assert_eq!(line, "release");
        host.service
            .submit(client.remove(11, receipt.task, receipt.control_version))
            .expect("remove");
        assert_eq!(host.files(&root).release(receipt.task), Ok(true));
        assert_eq!(
            host.files(&root).sources(&vault).create(
                client.create(10, 20, 30),
                &managed::targets(),
                &list
            ),
            Ok(receipt)
        );
        send("released");
        assert!(io::stdin().lines().next().is_none());
    }
}
