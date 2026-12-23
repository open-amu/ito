//! Output release erases both batches or neither. Only keyed replay
//! evidence remains, even if the same output belongs to a different task.

use super::*;

#[test]
fn skipping_a_metadata_slot_rolls_back_admission_or_the_entire_release() {
    let (db, host, client, _dir, root) = setup();
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("fresh profile");
    let files = host.files(&root);
    let sources = files.sources(&vault);
    let list = trackers(SECRET);
    let first = sources
        .create(client.create(1, 2, 3), &targets(), &list)
        .expect("initial");
    let (writer, binding) = bind(&host, client, &root, first);
    let submit = |list| sources.supplement(client.scope, input(binding, manifest(4, 9)), list);
    let conn = Connection::open(db.path()).expect("inject");
    conn.execute_batch(
        "CREATE TRIGGER skip_new BEFORE INSERT ON metadata_sources
        WHEN NEW.ordinal=2 BEGIN SELECT RAISE(IGNORE); END;",
    )
    .expect("fault");
    let initial = load(&host, client, first);
    let before = db.totals();
    assert!(submit(&list).is_err());
    assert_eq!(metadata(&host, client, first), None);
    assert_eq!(load(&host, client, first), initial);
    assert_eq!(db.totals(), before);
    conn.execute_batch("DROP TRIGGER skip_new")
        .expect("remove fault");
    submit(&list).expect("accept");
    let late = metadata(&host, client, first).expect("late");
    remove(&host, client, first);
    writer.close().expect("close");
    drained(&host, client, binding.attempt);
    let pending = db.totals();
    conn.execute_batch(
        "CREATE TRIGGER skip_retirement BEFORE UPDATE ON metadata_sources
        WHEN NEW.ordinal=2 BEGIN SELECT RAISE(IGNORE); END;",
    )
    .expect("fault");
    assert!(files.release(first.task).is_err());
    assert_eq!(db.totals(), pending);
    assert_eq!(load(&host, client, first), initial);
    assert_eq!(metadata(&host, client, first), Some(late));
    assert!(!host.snapshot(client.scope, first.task).is_released());
    conn.execute_batch("DROP TRIGGER skip_retirement")
        .expect("remove fault");
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(metadata(&host, client, first), None);
    assert_eq!(host.store.load_sources(client.scope, first.task), Ok(None));
    let shape: (usize, usize, usize) = conn
        .query_row(
            "SELECT count(*),count(ciphertext),(SELECT count(ciphertext) FROM network_sources)
         FROM metadata_sources",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("retirement");
    assert_eq!(shape, (2, 0, 0));
    files
        .create(client.create(3, 2, 3), &targets())
        .expect("next owner");
    let done = db.totals();
    drop(keys.take(client.scope.profile, KeySlot::Encryption(key_version(1))));
    assert_eq!(submit(&list), Ok(()));
    assert_eq!(
        submit(&trackers("other")),
        Err(failure(StoreFailure::RequestConflict))
    );
    assert_eq!(metadata(&host, client, first), None);
    assert_eq!(db.totals(), done);
}

#[test]
fn restoring_a_live_supplement_requires_current_authorization_and_preserves_its_key_version() {
    let (_db, host, client, _dir, root) = setup();
    let (first, _) = accepted(&host, client, &root);
    let (_writer, binding) = bind(&host, client, &root, first);
    let keys = MemoryKeys::default();
    let vault = Vault::new(&keys, client.scope.profile, key_version(1));
    vault.provision().expect("profile");
    let list = trackers(SECRET);
    let original = input(binding, manifest(4, 9));
    host.files(&root)
        .sources(&vault)
        .supplement(client.scope, original.clone(), &list)
        .expect("accepted");
    let stored = metadata(&host, client, first).expect("supplement");
    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    redacted(&fs::read(backup.path()).expect("backup bytes"), &keys);
    let restored = backup.restore();
    assert_eq!(
        restored
            .store
            .load_metadata_sources(client.scope, first.task),
        Err(StoreFailure::WrongEpoch)
    );
    let current = restored.client(1);
    let loaded = metadata(&restored, current, first).expect("new authority");
    assert_eq!(stored, loaded);
    let rotated = Vault::new(&keys, current.scope.profile, key_version(2));
    rotated.rotate().expect("rotate");
    rotated.verify_metadata(&loaded).expect("historical slot");
    assert_eq!(
        restored
            .files(&root)
            .sources(&rotated)
            .supplement(current.scope, original, &list),
        Ok(())
    );
    drop(keys.take(client.scope.profile, KeySlot::Encryption(key_version(1))));
    assert_eq!(
        rotated.verify_metadata(&loaded),
        Err(SourceError::KeyUnavailable)
    );
}

#[test]
fn reopening_rejects_an_incomplete_supplement_or_a_structurally_invalid_layout() {
    for (guard, damage) in [
        (
            "protect_metadata_source_update",
            "UPDATE metadata_sources SET ciphertext=NULL WHERE ordinal=1",
        ),
        (
            "protect_metadata_source_set_update",
            "UPDATE metadata_source_sets SET layout=zeroblob(24)",
        ),
        (
            "protect_metadata_source_set_update",
            "UPDATE metadata_source_sets SET source_id=3",
        ),
    ] {
        let (db, host, client, _dir, root) = setup();
        let (first, _) = accepted(&host, client, &root);
        let (writer, binding) = bind(&host, client, &root, first);
        let keys = MemoryKeys::default();
        let vault = Vault::new(&keys, client.scope.profile, key_version(1));
        vault.provision().expect("profile");
        host.files(&root)
            .sources(&vault)
            .supplement(
                client.scope,
                input(binding, manifest(4, 9)),
                &trackers(SECRET),
            )
            .expect("batch");
        writer.close().expect("close");
        let mode = ito_sqlite::OpenMode::Existing {
            profile: host.history.profile,
            epoch: host.history.epoch,
        };
        host.close();
        let conn = Connection::open(db.path()).expect("fixture");
        assert!(conn.execute(damage, []).is_err());
        let trigger: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name=?1",
                [guard],
                |r| r.get(0),
            )
            .expect("guard");
        conn.execute_batch(&format!("DROP TRIGGER {guard}; {damage}; {trigger}"))
            .expect("simulate damage while preserving schema");
        drop(conn);
        assert!(matches!(
            ito_sqlite::SqliteStore::open(&db.path(), mode, ito_runtime::SystemClock),
            Err(ito_sqlite::StoreError::Corrupt)
        ));
    }
}
