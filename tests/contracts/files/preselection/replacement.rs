//! The last unsent choice owns the next readback. All earlier receipts
//! stay bound to their original versions and keep their files reserved.

use super::*;
use ito_sqlite::{OpenMode, SqliteStore, StoreError};

fn queue(host: &Host, client: Client, root: &Root) -> [(Request, SelectionInput, Receipt); 2] {
    let input = Extraction(1);
    let files = host.files(root);
    let created = files
        .create_with_metainfo(client.create(1, 2, 3), &targets(), &input.bytes())
        .expect("create");
    let first = request(client, created);
    let initial = input.select(1);
    let receipt = files.select(first.clone(), initial.clone()).expect("first");
    let next = input
        .select(2)
        .replace_before_dispatch(initial.choice().key())
        .expect("new set");
    assert!(
        files
            .select(change(client, receipt, 4), next.clone())
            .is_err()
    );
    let paused = host
        .service
        .submit(client.pause(3, created.task, receipt.control_version))
        .expect("pause");
    let replace = change(client, paused, 4);
    let accepted = files
        .select(replace.clone(), next.clone())
        .expect("queued replacement");
    assert_eq!(accepted.revision.get(), paused.revision.get() + 1);
    assert_eq!(
        accepted.control_version.get(),
        paused.control_version.get() + 1
    );
    assert_eq!(accepted.sequence.get(), paused.sequence.get() + 1);
    [(first, initial, receipt), (replace, next, accepted)]
}

#[test]
fn replacing_a_paused_choice_keeps_both_claims_without_manufacturing_an_observation() {
    let (db, host, client, _dir, root) = setup();
    let requests = queue(&host, client, &root);
    let (_, last, accepted) = &requests[1];
    let task = accepted.task;
    let before = host.snapshot(client.scope, task);
    assert_eq!(before.last_attempt(), None);
    assert_eq!(
        before.selection(),
        Some(SelectionStatus::Pending(last.choice().key()))
    );
    assert_eq!(before.confirmed_selection(), None);
    let facts: (u64, u64, u64, u64) = db
        .reader()
        .query_row(
            "SELECT (SELECT count(*) FROM payload_claims), (SELECT count(*) FROM control_actions),
                (SELECT count(*) FROM selection_rejections), (SELECT count(*) FROM attempts)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("reservations");
    assert_eq!(facts, (2, 0, 0, 0));
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, task), before);
    host.service
        .submit(client.resume(5, task, accepted.control_version))
        .expect("resume");
    let driver = Driver {
        expected: targets(),
        registered: Some(Extraction(1).bytes().content_id()),
        ..Driver::new(&host)
    };
    let attempt = host
        .delivery(&driver)
        .dispatch_files(task, &root)
        .expect("grant");
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("writer"),
    };
    let bound = host.snapshot(client.scope, task);
    assert_eq!(bound.selection(), before.selection());
    assert_eq!(bound.confirmed_selection(), None);
    let totals = db.totals();
    for (key, input, receipt) in requests {
        let files = host.files(&root);
        assert_eq!(files.select(key.clone(), input.clone()), Ok(receipt));
        let forged = SelectionInput::new(binding, input.choice().clone()).expect("wrong origin");
        assert_eq!(
            files.select(key, forged),
            Err(ServiceError::Storage(StoreFailure::RequestConflict))
        );
    }
    assert_eq!(db.totals(), totals);
    driver.stop();
    host.close();
    assert_eq!(db.reopen().snapshot(client.scope, task), bound);
}

#[test]
fn release_before_dispatch_preserves_every_choice_and_refuses_reordered_receipts() {
    let (db, host, client, _dir, root) = setup();
    let requests = queue(&host, client, &root);
    let accepted = requests[1].2;
    let task = accepted.task;
    host.service
        .submit(client.remove(5, task, accepted.control_version))
        .expect("remove");
    assert_eq!(host.files(&root).release(task), Ok(true));
    let released = host.snapshot(client.scope, task);
    let mode = OpenMode::Existing {
        profile: host.history.profile,
        epoch: host.history.epoch,
    };
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, task), released);
    let totals = db.totals();
    assert_eq!(totals.claims, 0);
    for (key, input, receipt) in &requests {
        assert_eq!(
            host.files(&root).select(key.clone(), input.clone()),
            Ok(*receipt)
        );
    }
    assert_eq!(db.totals(), totals);
    host.close();
    let fixture = Connection::open(db.path()).expect("fixture");
    fixture
        .set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
            false,
        )
        .expect("fixture only");
    assert_eq!(
        fixture
            .execute(
                "UPDATE receipts SET control_version=1 WHERE operation_id=?1",
                [accepted.operation.get()],
            )
            .expect("put the replacement before the original"),
        1
    );
    drop(fixture);
    assert!(matches!(
        SqliteStore::open(&db.path(), mode, ito_runtime::SystemClock),
        Err(StoreError::Corrupt)
    ));
}

#[test]
fn preflight_refuses_to_assign_a_superseded_choice_a_picker_outcome() {
    let (db, host, client, _dir, root) = setup();
    queue(&host, client, &root);
    let mode = OpenMode::Existing {
        profile: host.history.profile,
        epoch: host.history.epoch,
    };
    host.close();
    let fixture = Connection::open(db.path()).expect("fixture");
    fixture
        .execute(
            "UPDATE selection_heads SET confirmations=1,confirmed_version=1",
            [],
        )
        .expect("invent readback");
    drop(fixture);
    assert!(matches!(
        SqliteStore::open(&db.path(), mode, ito_runtime::SystemClock),
        Err(StoreError::Corrupt)
    ));
}
