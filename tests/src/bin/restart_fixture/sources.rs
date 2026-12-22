//! The parent may kill this host either inside the keychain or after
//! an independently readable commit. Neither barrier transmits credentials.

use ito_contracts::{
    Host, managed,
    sources::{Step, Vault},
};
use ito_fs::Root;
use ito_ports::acceptance::EngineService;
use ito_ports::sources::{SourceKind, SourceList, SourceStore};
use std::{io, path::Path};

use super::{engine, send};

fn command() -> String {
    io::stdin().lines().next().expect("pipe").expect("command")
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let client = engine::client(&host, &command());
    let root = Root::register(&path.with_extension("files"), host.history.profile).expect("root");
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
    if let Some(line) = io::stdin().lines().next() {
        assert_eq!(line.expect("command"), "release");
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
