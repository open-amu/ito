//! Only the supervisor holds the native writer. Replacement hosts must
//! recover source authority from the selected keychain and SQLite alone.

#[path = "keychain/admission.rs"]
mod admission;
#[path = "keychain/process.rs"]
mod process;
#[path = "keychain/rotation.rs"]
mod rotation;

use super::*;
use ito_contracts::crash;
#[cfg(target_os = "macos")]
use ito_credentials::Keychain;
#[cfg(windows)]
use ito_credentials::UserDataProtection as Keychain;
use ito_libtorrent::sources::Metainfo;
use ito_ports::sources::SourceList;

fn metainfo() -> (Metainfo, SourceList) {
    let clean = pieces::metadata();
    let (validated, extracted) = Metainfo::extract(&sources::enrich(&clean)).expect("separate");
    assert_eq!(validated.metainfo_bytes().bytes(), clean);
    assert_eq!(extracted.entries().len(), 4);
    (validated, extracted)
}

// The supervisor checks the fixture against the live native layout before
// any child is allowed to submit the corresponding metadata.
fn layout() -> FileManifest {
    let entries = [(1, 3), (2, 16384), (3, 4)].map(|(slot, bytes)| LayoutEntry::Payload {
        file_id: file(slot),
        bytes,
    });
    FileManifest::new(ManifestId::new(71).expect("layout"), 16384, &entries).expect("manifest")
}

fn counts(db: &Database) -> (u64, u64, u64, u64) {
    db.reader()
        .query_row(
            "SELECT count(*),count(ciphertext),
                     (SELECT count(*) FROM metadata_sources),
                     (SELECT count(ciphertext) FROM metadata_sources)
             FROM network_sources",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("durable rows")
}

#[test]
fn a_killed_rotation_preserves_the_initial_receipt_and_both_source_batches() {
    if process::worker() {
        return;
    }
    let workspace = process::directory();
    let db = Database::temporary_in(workspace.path());
    let dir = ManagedDir::new_in(workspace.path()).expect("private files");
    let host = db.create();
    let client = host.client(1);
    let request = client.create(1, 2, 3);
    host.close();

    for role in ["create", "before", "inserted"] {
        process::run(&workspace, &db, &dir, client, role);
        assert_eq!(db.totals(), ito_contracts::Totals::created(1));
        assert_eq!(counts(&db), (1, 1, 0, 0));
    }
    let host = db.reopen_after_kill();
    let receipt = host
        .service
        .receipt(client.scope, request.command.id())
        .expect("authorized")
        .expect("original receipt");
    let task = host.snapshot(client.scope, receipt.task);
    let root = crash::register_after_kill(dir.path(), host.history.profile);
    let saved = host
        .files(&root)
        .load_metainfo(client.scope, receipt.task)
        .expect("owner")
        .expect("stored envelope");
    let driver = register(&host, &task, saved.bytes(), 64);
    let (binding, manifest) = dispatch(&host, &driver, &root, client, receipt.task);
    assert_eq!(manifest, layout());
    let bound = host.snapshot(client.scope, receipt.task);
    let before = db.totals();
    root.close();
    host.close();
    for role in ["supplement", "verify"] {
        process::run(&workspace, &db, &dir, client, role);
        assert_eq!(db.totals(), before);
        assert_eq!(counts(&db), (1, 1, 4, 4));
        let observed = driver.pump(binding).expect("surviving writer");
        assert_eq!(observed.manifest, manifest);
        assert_eq!(observed.network_bytes, 0);
        assert!(!observed.transferring);
    }

    let host = db.reopen_after_kill();
    let root = crash::register_after_kill(dir.path(), host.history.profile);
    let trial = Trial {
        driver,
        binding,
        manifest,
        host,
        client,
        root,
        dir,
        db,
    };
    assert_eq!(trial.snapshot(), bound);
    let selected = trial.confirm(&[file(2)]);
    trial
        .driver
        .submit_piece(&selected, 1, b"aaatail".to_vec())
        .expect("short piece");
    assert_eq!(trial.settle().piece, PieceState::Idle);
    assert_eq!(trial.driver.have(binding, 1), Ok(true));
    trial
        .host
        .service
        .submit(client.remove(3, receipt.task, selected.control_version()))
        .expect("remove");
    assert_eq!(
        trial.host.files(&trial.root).release(receipt.task),
        Ok(false)
    );
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(counts(&trial.db), (1, 1, 4, 4));
    trial.driver.close().expect("join writer");
    trial.root.close();
    trial.host.close();

    process::run(&workspace, &trial.db, &trial.dir, client, "release");
    let retired = trial.db.totals();
    assert_eq!(retired.claims, 0);
    assert_eq!(counts(&trial.db), (1, 0, 4, 0));
    process::run(&workspace, &trial.db, &trial.dir, client, "replay");
    assert_eq!(trial.db.totals(), retired);
    assert_eq!(counts(&trial.db), (1, 0, 4, 0));
    let host = trial.db.reopen();
    assert_eq!(
        host.service.receipt(client.scope, request.command.id()),
        Ok(Some(receipt))
    );
    assert!(host.snapshot(client.scope, receipt.task).is_released());
    host.close();
    drop((trial.db, trial.dir));
    workspace.close().expect("remove synthetic keychain");
}
