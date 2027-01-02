//! Release removes the last live credential in the transaction that
//! retires the claim. The original receipt still authenticates the caller.

use super::*;

fn available(db: &Database, task: TaskId) -> usize {
    db.reader()
        .query_row(
            "SELECT count(ciphertext) FROM network_sources WHERE task_id=?1",
            [task.get()],
            |row| row.get(0),
        )
        .expect("ciphertexts")
}

#[test]
fn release_retires_only_the_owned_ciphertexts_and_keeps_replay_evidence() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::default();
    let receipt = create(&host, client, &root, &vault);
    let request = client.create(1, 2, 3);
    let files = host.files(&root);
    let sibling = files
        .sources(&vault)
        .create(client.create(3, 2, 4), &targets(), &sources())
        .expect("second task");
    let original = load(&host, client, receipt.task);
    let second = load(&host, client, sibling.task);
    let sql = Connection::open(db.path()).expect("independent connection");
    assert!(
        sql.execute(
            "UPDATE network_sources SET ciphertext=NULL WHERE task_id=?1",
            [receipt.task.get()]
        )
        .is_err()
    );
    remove(&host, client, receipt);
    assert_eq!(available(&db, receipt.task), 3);
    assert_eq!(files.release(receipt.task), Ok(true));
    assert_eq!(available(&db, receipt.task), 0);
    assert_eq!(
        host.store.load_sources(client.scope, receipt.task),
        Ok(None)
    );
    assert_eq!(source_counts(&db), (2, 6));
    assert_eq!(load(&host, client, sibling.task), second);
    let stored: Vec<u8> = db
        .reader()
        .query_row(
            "SELECT tag FROM network_source_sets WHERE task_id=?1",
            [receipt.task.get()],
            |r| r.get(0),
        )
        .expect("retained evidence");
    assert_eq!(stored, original.tag());
    assert!(
        sql.execute(
            "UPDATE network_sources SET ciphertext=x'01' WHERE task_id=?1",
            [receipt.task.get()]
        )
        .is_err()
    );
    assert!(
        sql.execute(
            "UPDATE network_sources SET tier=4 WHERE task_id=?1 AND ordinal=1",
            [receipt.task.get()]
        )
        .is_err()
    );
    assert_eq!(
        files
            .sources(&vault)
            .create(request.clone(), &targets(), &sources()),
        Ok(receipt)
    );
    assert_eq!(
        files
            .sources(&vault)
            .create(request.clone(), &targets(), &trackers(PRIMARY, FALLBACK, 0)),
        Err(storage(StoreFailure::RequestConflict))
    );
    assert_eq!(
        files.create(request.clone(), &targets()),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(vault.issued(), 6);
    drop(sql);
    host.close();
    let reopened = db.reopen();
    assert_eq!(
        reopened.store.load_sources(client.scope, receipt.task),
        Ok(None)
    );
    assert_eq!(
        reopened
            .files(&root)
            .sources(&vault)
            .create(request, &targets(), &sources()),
        Ok(receipt)
    );
    assert_eq!(load(&reopened, client, sibling.task), second);
    reopened.close();
}

#[test]
fn skipping_one_credential_or_aborting_the_update_rolls_back_release_and_event() {
    for fault in ["RAISE(IGNORE)", "RAISE(ABORT,'stop')"] {
        let (db, host, client, _dir, root) = setup();
        let receipt = create(&host, client, &root, &Vault::default());
        remove(&host, client, receipt);
        let before = host.snapshot(client.scope, receipt.task);
        let totals = db.totals();
        let group_counts = counts(&db);
        let envelopes = load(&host, client, receipt.task);
        let sql = Connection::open(db.path()).expect("inject fault");
        sql.execute_batch(&format!(
            "CREATE TRIGGER skip_retirement BEFORE UPDATE OF ciphertext ON network_sources
            WHEN OLD.ordinal=2 BEGIN SELECT {fault}; END;"
        ))
        .expect("fault");
        assert!(host.files(&root).release(receipt.task).is_err());
        assert_eq!(host.snapshot(client.scope, receipt.task), before);
        assert_eq!(db.totals(), totals);
        assert_eq!(counts(&db), group_counts);
        assert_eq!(load(&host, client, receipt.task), envelopes);
        sql.execute_batch("DROP TRIGGER skip_retirement")
            .expect("remove fault");
        assert_eq!(host.files(&root).release(receipt.task), Ok(true));
        assert_eq!(available(&db, receipt.task), 0);
    }
}
