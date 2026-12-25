//! Termination during sealing must leave the same request usable. Once
//! accepted, the exact opaque bytes must survive without the original host.

use super::*;
use ito_ports::sources::{SourceKind, SourceStore};

fn envelopes(db: &Database) -> Vec<Vec<u8>> {
    db.reader()
        .prepare("SELECT ciphertext FROM network_sources ORDER BY ordinal")
        .expect("opaque records")
        .query_map([], |row| row.get(0))
        .expect("read")
        .collect::<Result<_, _>>()
        .expect("envelopes")
}

#[test]
fn a_kill_inside_the_keychain_allows_retry_and_a_kill_after_commit_preserves_every_envelope() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let path = db.path().canonicalize().expect("database");
    let root_path = path.with_extension("files");
    ito_contracts::create_private_directory(&root_path).expect("private root");
    host.close();

    let begin = || {
        let mut child = Peer::start("source-admission", &path);
        let auth = format!(
            "{} {}",
            client.scope.authorization.get(),
            client.window.serial
        );
        assert_eq!(child.request(&auth), "sealing");
        child
    };
    begin().crash();
    let interrupted = db.reopen_after_kill();
    assert_eq!(db.totals(), Totals::default());
    assert!(envelopes(&db).is_empty());
    assert_eq!(
        interrupted
            .service
            .receipt(client.scope, request.command.id()),
        Ok(None)
    );
    interrupted.close();

    let mut child = begin();
    assert_eq!(child.request("commit"), "committed");
    let saved = envelopes(&db);
    let tag: Vec<u8> = db
        .reader()
        .query_row("SELECT tag FROM network_source_sets", [], |row| row.get(0))
        .expect("source tag");
    assert_eq!(saved.len(), 2);
    assert_ne!(saved[0], saved[1]);
    child.crash();

    let reopened = db.reopen_after_kill();
    let receipt = reopened
        .service
        .receipt(client.scope, request.command.id())
        .expect("authorized")
        .expect("durable receipt");
    let sealed = reopened
        .store
        .load_sources(client.scope, receipt.task)
        .expect("authorized")
        .expect("durable sources");
    assert_eq!(sealed.binding().task, receipt.task);
    assert_eq!(
        sealed.binding().source,
        reopened
            .snapshot(client.scope, receipt.task)
            .download()
            .source
    );
    assert!(sealed.tag().as_slice() == tag);
    assert_eq!(sealed.entries().len(), saved.len());
    assert_eq!(sealed.entries()[0].kind(), SourceKind::Tracker);
    assert_eq!(sealed.entries()[1].kind(), SourceKind::ExplicitPeer);
    for (entry, original) in sealed.entries().iter().zip(saved) {
        assert!(entry.ciphertext() == original);
    }
    let root = ito_contracts::crash::register_after_kill(&root_path, reopened.history.profile);
    assert_eq!(
        reopened.files(&root).create(request, &managed::targets()),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(db.totals(), Totals::created(1));
    root.close();
    reopened.close();
}

#[test]
fn a_kill_after_release_preserves_the_receipt_without_any_recoverable_envelopes() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let path = db.path().canonicalize().expect("database");
    ito_contracts::create_private_directory(&path.with_extension("files")).expect("private root");
    host.close();
    let mut child = Peer::start("source-admission", &path);
    let auth = format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial
    );
    assert_eq!(child.request(&auth), "sealing");
    assert_eq!(child.request("commit"), "committed");
    assert_eq!(envelopes(&db).len(), 2);
    assert_eq!(child.request("release"), "released");
    child.crash();
    let reopened = db.reopen_after_kill();
    let receipt = reopened
        .service
        .receipt(client.scope, request.command.id())
        .expect("current grant")
        .expect("retained replay");
    assert!(reopened.snapshot(client.scope, receipt.task).is_released());
    assert_eq!(
        reopened.store.load_sources(client.scope, receipt.task),
        Ok(None)
    );
    let shape: (usize, usize) = db
        .reader()
        .query_row(
            "SELECT count(*),count(ciphertext) FROM network_sources",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("roles without ciphertext");
    assert_eq!(shape, (2, 0));
    reopened.close();
}

#[test]
fn a_kill_on_either_side_of_metadata_commit_never_changes_the_initial_receipt_or_its_credentials() {
    use ito_ports::sources::MetadataStore;
    for committed in [false, true] {
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let request = client.create(10, 20, 30);
        let path = db.path().canonicalize().expect("database");
        ito_contracts::create_private_directory(&path.with_extension("files")).expect("root");
        host.close();
        let mut child = Peer::start("source-admission", &path);
        let auth = format!(
            "{} {}",
            client.scope.authorization.get(),
            client.window.serial
        );
        assert_eq!(child.request(&auth), "sealing");
        assert_eq!(child.request("commit"), "committed");
        let initial = envelopes(&db);
        assert_eq!(child.request("supplement"), "sealing");
        let before = db.totals();
        if committed {
            assert_eq!(child.request("commit"), "supplemented");
        }
        child.crash();
        let reopened = db.reopen_after_kill();
        assert_eq!(db.totals(), before);
        assert_eq!(envelopes(&db), initial);
        let receipt = reopened
            .service
            .receipt(client.scope, request.command.id())
            .expect("authorized")
            .expect("receipt");
        let saved = reopened
            .store
            .load_metadata_sources(client.scope, receipt.task)
            .expect("verify");
        assert_eq!(saved.is_some(), committed);
        if let Some(saved) = saved {
            assert_eq!(saved.manifest_id().get(), 8);
            assert_eq!(saved.sources().binding().task, receipt.task);
            assert_eq!(saved.sources().entries().len(), 2);
            assert_eq!(saved.sources().entries()[1].kind(), SourceKind::WebSeed);
        }
        reopened.close();
    }
}
