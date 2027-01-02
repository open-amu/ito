//! T02. Failure inside a short transaction must be distinguishable from a lost reply.

use ito_contracts::{Database, Totals, writer};
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::ServiceError::Storage;
use rusqlite::{Connection, OpenFlags};

fn inject(db: &Database, sql: &str) {
    Connection::open_with_flags(db.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .expect("open fixture connection")
        .execute_batch(sql)
        .expect("install or remove fault");
}

#[test]
fn event_failure_leaves_no_acceptance_or_claim_and_the_same_request_can_retry() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    inject(
        &db,
        "CREATE TRIGGER fail_event BEFORE INSERT ON events
                 BEGIN SELECT RAISE(ABORT, 'event fault'); END;",
    );

    assert_eq!(
        host.service.submit(request.clone()),
        Err(Storage(StoreFailure::Unavailable))
    );
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(
        host.service.receipt(client.scope, request.command.id()),
        Ok(None)
    );
    host.close();

    inject(&db, "DROP TRIGGER fail_event");
    let host = db.reopen();
    assert_eq!(db.totals(), Totals::default());
    host.service.submit(request).expect("retry after rollback");
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn failed_receipt_write_rolls_back_the_removal_and_supersession() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted task");
    let initial = host.snapshot(client.scope, first.task);
    let remove = client.remove(11, first.task, first.control_version);
    inject(
        &db,
        "CREATE TRIGGER fail_receipt BEFORE INSERT ON receipts
                 BEGIN SELECT RAISE(ABORT, 'receipt fault'); END;",
    );

    assert_eq!(
        host.service.submit(remove.clone()),
        Err(Storage(StoreFailure::Unavailable))
    );
    assert_eq!(host.snapshot(client.scope, first.task), initial);
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(
        host.service.receipt(client.scope, remove.command.id()),
        Ok(None)
    );

    inject(&db, "DROP TRIGGER fail_receipt");
    host.service
        .submit(remove)
        .expect("original version remains valid");
}

#[test]
fn exhausting_replans_preserves_the_stale_plan_error() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let accepted = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let remove = client.remove(11, accepted.task, accepted.control_version);
    inject(
        &db,
        "CREATE TRIGGER lose_update BEFORE UPDATE ON tasks
                 BEGIN SELECT RAISE(IGNORE); END;",
    );
    assert_eq!(
        host.service.submit(remove.clone()),
        Err(Storage(StoreFailure::StalePlan))
    );
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(
        host.service.receipt(client.scope, remove.command.id()),
        Ok(None)
    );
    inject(&db, "DROP TRIGGER lose_update");
    host.service
        .submit(remove)
        .expect("original version is still current");
}

#[test]
fn lost_reply_is_recoverable_without_another_operation_after_restart() {
    let db = Database::temporary();
    let host = db.create();
    let request = host.client(1).create(10, 20, 30);
    // Discard all server-assigned identities, just as a caller losing the response would.
    host.service
        .submit(request.clone())
        .expect("commit succeeded");
    host.close();

    let host = db.reopen();
    let recovered = host
        .service
        .receipt(request.scope, request.command.id())
        .expect("query receipt")
        .expect("recover result");
    assert_eq!(host.service.submit(request), Ok(recovered));
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn aborting_the_second_stop_leaves_neither_stop_and_preserves_the_original_intent() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, first.task), 1);
    let bound = host.observe(&sent, writer(attempt, 9));
    let conflict = host.observe(&bound, writer(attempt, 7));
    let before = db.totals();
    inject(
        &db,
        "CREATE TRIGGER fail_second_stop BEFORE INSERT ON outbox
                 WHEN NEW.kind='stop' AND EXISTS (SELECT 1 FROM outbox WHERE kind='stop')
                 BEGIN SELECT RAISE(ABORT, 'stop fault'); END;",
    );
    let remove = client.remove(11, first.task, first.control_version);
    assert_eq!(
        host.service.submit(remove.clone()),
        Err(Storage(StoreFailure::Unavailable))
    );
    assert!(db.stops().is_empty());
    assert_eq!(db.totals(), before);
    assert_eq!(host.snapshot(client.scope, first.task), conflict);
    inject(&db, "DROP TRIGGER fail_second_stop");
    host.service.submit(remove).expect("retry");
    assert_eq!(db.stops(), vec![7, 9]);
}

#[test]
fn silently_skipped_required_rows_never_produce_a_receipt() {
    let db = Database::temporary();
    let host = db.create();
    let request = host.client(1).create(10, 20, 30);
    for table in [
        "tasks",
        "executions",
        "claims",
        "outbox",
        "operations",
        "receipts",
        "events",
    ] {
        inject(
            &db,
            &format!(
                "CREATE TRIGGER skip_row BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(IGNORE); END;"
            ),
        );
        assert!(
            host.service.submit(request.clone()).is_err(),
            "silently skipped {table}"
        );
        assert_eq!(
            db.totals(),
            Totals::default(),
            "partial acceptance in {table}"
        );
        inject(&db, "DROP TRIGGER skip_row");
    }
    host.service
        .submit(request)
        .expect("retry after every partial write rolled back");
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn a_skipped_revocation_must_not_report_success() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    inject(
        &db,
        "CREATE TRIGGER skip_revoke BEFORE UPDATE OF active ON principals
                BEGIN SELECT RAISE(IGNORE); END;",
    );
    assert!(host.store.revoke(owner.scope.principal).is_err());
    inject(&db, "DROP TRIGGER skip_revoke");
    host.store
        .revoke(owner.scope.principal)
        .expect("retry revocation");
    assert_eq!(
        host.service.submit(owner.create(10, 20, 30)),
        Err(Storage(StoreFailure::Unauthorized))
    );
}
