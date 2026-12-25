//! Independent readers must recover every opaque envelope. Neither live
//! database files nor public projections may expose an endpoint or a passkey.

use super::*;
use ito_ports::watch::Filter;
use ito_runtime::Watch;
use std::{num::NonZeroU16, time::Duration};

fn check_redaction(bytes: &[u8]) {
    for marker in [
        "origin-marker",
        "mirror-marker",
        "seed-marker",
        "first-private-marker",
        "second-private-marker",
    ] {
        assert!(
            !bytes
                .windows(marker.len())
                .any(|slice| slice == marker.as_bytes())
        );
    }
}

fn inspect_files(db: &Database) {
    let path = db.path();
    check_redaction(&fs::read(&path).expect("database"));
    for file in fs::read_dir(path.parent().expect("database folder")).expect("all sidecars") {
        let file = file.expect("sidecar").path();
        if file != path && file.is_file() {
            // On Windows, even reading past EOF would overlap the mandatory
            // lock. Prove that the profile lock contains no bytes instead.
            if cfg!(windows) && file == path.with_extension("db.ito-lock") {
                assert_eq!(fs::metadata(&file).expect("profile lock").len(), 0);
            } else {
                check_redaction(&fs::read(file).expect("read sidecar"));
            }
        }
    }
}

#[test]
fn sealed_sources_survive_backup_and_restart_without_showing_up_in_the_wal_or_events() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::default();
    let backup = Database::temporary();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let cursor = watch
        .snapshot(scope, Filter::All)
        .expect("before create")
        .finish(scope)
        .expect("no tasks");
    let receipt = create(&host, client, &root, &vault);
    let stored = load(&host, client, receipt.task);
    vault.verify(&stored, &sources());
    assert_eq!(source_counts(&db), (1, 3));
    let snapshot = host.snapshot(scope, receipt.task);
    let request = client.create(1, 2, 3);
    let list = sources();
    let diagnostic = format!("{request:?} {list:?} {stored:?} {receipt:?} {snapshot:?}");
    check_redaction(diagnostic.as_bytes());
    {
        let mut projection = watch.snapshot(scope, Filter::All).expect("after create");
        let page = projection
            .next_page(scope, NonZeroU16::MAX)
            .expect("visible task");
        assert_eq!(page.len(), 1);
        check_redaction(format!("{page:?}").as_bytes());
        let mut events = watch
            .subscribe(scope, cursor, NonZeroU16::MAX)
            .expect("history");
        let change = events
            .next_batch(scope, Duration::ZERO)
            .expect("scan")
            .expect("creation event");
        assert_eq!(change.changes().len(), 1);
        check_redaction(format!("{:?}", change.changes()).as_bytes());
    }
    let wal = db.path().with_extension("db-wal");
    assert!(fs::metadata(wal).expect("open WAL").len() > 0);
    inspect_files(&db);
    host.store.backup(&backup.path()).expect("online backup");
    inspect_files(&backup);
    host.close();
    inspect_files(&db);

    let reopened = db.reopen();
    assert_eq!(create(&reopened, client, &root, &vault), receipt);
    assert_eq!(load(&reopened, client, receipt.task), stored);
    assert_eq!(vault.issued(), 3);
    reopened.close();

    let restored = backup.restore();
    assert_ne!(restored.history, scope.history());
    assert_eq!(
        restored.store.load_sources(scope, receipt.task),
        Err(StoreFailure::WrongEpoch)
    );
    let renewed = restored.client(1);
    let inherited = load(&restored, renewed, receipt.task);
    assert_eq!(inherited, stored);
    vault.verify(&inherited, &list);
    restored.close();
    inspect_files(&backup);
}
