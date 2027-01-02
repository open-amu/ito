//! A request key covers the whole immutable file list and root. A failed
//! member must leave no accepted task, claim, event or receipt behind.

use super::*;
use ito_ports::files::FileKind;

#[test]
fn replays_include_root_order_spelling_roles_and_managed_mode() {
    let (db, host, client, dir, root) = setup();
    let request = client.create(1, 2, 3);
    let (first, original) = accepted(&host, client, &root);
    let files = host.files(&root);
    assert_eq!(files.create(request.clone(), &targets()), Ok(first));
    let conflict = Err(ServiceError::Storage(StoreFailure::RequestConflict));
    assert_eq!(host.service.submit(request.clone()), conflict);
    let mut renamed = targets();
    renamed[0].path = "data/Payload".into();
    let mut changed = targets();
    changed[1].kind = FileKind::Hidden;
    let mut reversed = targets();
    reversed.reverse();
    for other in [renamed, changed, reversed] {
        assert_eq!(files.create(request.clone(), &other), conflict);
    }
    let (_sibling, other) = ito_contracts::managed_root(host.history.profile);
    assert_eq!(
        host.files(&other).create(request.clone(), &targets()),
        conflict
    );
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(counts(&db), (1, 2, 2));
    // Owner seal, a single group lock and a single container.
    assert_eq!(fs::read_dir(dir.path()).expect("root").count(), 3);
    remove(&host, client, first);
    assert_eq!(host.recovery(&Offline).release(first.task), Ok(false));
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
    assert_eq!(files.create(request, &targets()), Ok(first));
    let next = files
        .create(client.create(3, 4, 3), &targets())
        .expect("new owner");
    let fresh = host
        .store
        .manifest(host.history, next.task)
        .expect("new directory");
    assert_ne!(original.name(), fresh.name());
    assert!(dir.path().join(original.name()).exists());
    let plain = client.create(4, 5, 6);
    host.service.submit(plain.clone()).expect("plain task");
    assert_eq!(files.create(plain, &targets()), conflict);
}

#[test]
fn a_failed_or_silently_skipped_member_rolls_back_the_entire_group() {
    for failure in ["RAISE(ABORT,'fault')", "RAISE(IGNORE)"] {
        let (db, host, client, _dir, root) = setup();
        let input = client.create(1, 2, 3);
        let conn = Connection::open(db.path()).expect("inject fault");
        conn.execute_batch(&format!(
            "CREATE TRIGGER skip_file BEFORE INSERT ON file_claims
            WHEN NEW.ordinal=1 BEGIN SELECT {failure}; END;"
        ))
        .expect("install");
        assert!(host.files(&root).create(input.clone(), &targets()).is_err());
        assert_eq!(db.totals(), Totals::default());
        assert_eq!(counts(&db), (0, 0, 0));
        assert_eq!(
            host.service.receipt(client.scope, input.command.id()),
            Ok(None)
        );
        conn.execute_batch("DROP TRIGGER skip_file")
            .expect("restore");
        host.files(&root).create(input, &targets()).expect("retry");
        assert_eq!(db.totals(), Totals::created(1));
        assert_eq!(counts(&db), (1, 2, 2));
    }
}

#[test]
fn an_invalid_grant_or_ambiguous_tree_never_prepares_a_container() {
    let (db, host, client, dir, root) = setup();
    let files = host.files(&root);
    let before = fs::read_dir(dir.path()).expect("root").count();
    for name in [
        "Data",
        "data/payload",
        "data/../escape",
        "DATA/PAYLOAD/part",
    ] {
        let mut invalid = targets();
        invalid[1].path = name.into();
        assert!(files.create(client.create(1, 2, 3), &invalid).is_err());
    }
    host.store.revoke(client.scope.principal).expect("revoke");
    assert_eq!(
        files.create(client.create(1, 2, 3), &targets()),
        Err(ServiceError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(fs::read_dir(dir.path()).expect("root").count(), before);
}

#[test]
fn every_auxiliary_role_is_claimed_in_the_same_transaction() {
    let (db, host, client, _dir, root) = setup();
    let targets = [
        FileKind::Payload,
        FileKind::Boundary,
        FileKind::Temporary,
        FileKind::Control,
        FileKind::Hidden,
    ]
    .map(|kind| ito_ports::files::Target {
        kind,
        path: format!("dir/{kind:?}"),
    });
    let first = host
        .files(&root)
        .create(client.create(1, 2, 3), &targets)
        .expect("accept");
    let group = host
        .store
        .manifest(host.history, first.task)
        .expect("all members");
    assert!(group.artifacts.iter().map(|a| &a.target).eq(&targets));
    assert_eq!(counts(&db), (1, 5, 5));
}

#[test]
fn a_missing_member_of_a_live_group_is_corruption_on_read_and_reopen() {
    let (db, host, client, _dir, root) = setup();
    let (first, _) = accepted(&host, client, &root);
    let history = host.history;
    Connection::open(db.path())
        .expect("fault")
        .execute_batch("DELETE FROM file_claims WHERE ordinal=1")
        .expect("inject");
    assert!(matches!(
        host.store.manifest(history, first.task),
        Err(StoreFailure::Corrupt)
    ));
    host.close();
    let mode = ito_sqlite::OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    };
    assert!(matches!(
        ito_sqlite::SqliteStore::open(&db.path(), mode, ito_runtime::SystemClock),
        Err(ito_sqlite::StoreError::Corrupt)
    ));
    assert_eq!(counts(&db), (1, 2, 1));
}

#[test]
fn name_limits_apply_to_spelling_not_to_expanded_comparison_keys() {
    let (db, host, client, _dir, root) = setup();
    let mut input = targets();
    // Leave space for the temporary root and generated container on Windows.
    // Each syllable expands to nine UTF-8 bytes in the comparison key.
    let syllables = if cfg!(windows) { 40 } else { 60 };
    input[0].path = vec!["한".repeat(syllables); 3].join("/");
    input[1].path = "é".repeat(127);
    let request = client.create(1, 2, 3);
    let receipt = host
        .files(&root)
        .create(request.clone(), &input)
        .expect("valid raw spelling");
    let manifest = host
        .store
        .manifest(host.history, receipt.task)
        .expect("round trip");
    assert!(manifest.artifacts[0].key.len() > 1024);
    assert!(manifest.artifacts.iter().map(|a| &a.target).eq(&input));
    assert_eq!(host.files(&root).create(request, &input), Ok(receipt));
    root.write_handle(&manifest)
        .expect("pin expanded names")
        .close()
        .expect("close");
    assert_eq!(counts(&db), (1, 2, 2));
}

#[test]
fn comparison_collisions_do_not_reserve_an_identity() {
    let (db, host, client, _dir, root) = setup();
    let mut input = targets();
    input[1].path = "DATA/PAYLOAD".into();
    assert!(
        host.files(&root)
            .create(client.create(1, 2, 3), &input)
            .is_err()
    );
    let conn = Connection::open(db.path()).expect("inspect");
    let reserved: usize = conn
        .query_row("SELECT count(*) FROM identity_reservations", [], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(reserved, 0);
}
