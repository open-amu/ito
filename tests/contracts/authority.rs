//! T01. Current authority and store epoch are prerequisites even for a matching receipt.

use ito_contracts::{Database, Totals};
use ito_engine::PlanError;
use ito_ports::{
    acceptance::{EngineService, Request, Scope},
    store::{
        ProfileId,
        StoreFailure::{ClockRegression, RequestConflict, RequestExpired, Unauthorized},
    },
};
use ito_runtime::ServiceError::{Planning, Storage};

#[test]
fn looking_up_a_task_owner_never_renews_a_revoked_grant_or_changes_a_live_one() {
    use ito_domain::TaskId;
    use ito_sqlite::StoreError;

    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let other = host.client(2);
    let accepted = host.service.submit(owner.create(10, 20, 30)).expect("task");
    let current = || {
        host.store
            .owner_scope(host.history, accepted.task)
            .expect("owner scope")
    };
    assert_eq!(current(), Some(owner.scope));
    assert_eq!(current(), Some(owner.scope));
    let mut wrong = host.history;
    wrong.epoch = ito_ports::store::StoreEpoch::new(host.history.epoch.get() + 1).expect("history");
    assert!(matches!(
        host.store.owner_scope(wrong, accepted.task),
        Err(StoreError::WrongEpoch)
    ));
    let missing = TaskId::new(1).expect("unallocated");
    assert_eq!(
        host.store
            .owner_scope(host.history, missing)
            .expect("lookup"),
        None
    );
    host.store.revoke(owner.scope.principal).expect("revoke");
    assert_eq!(current(), None);
    assert_eq!(host.service.task(other.scope, accepted.task), Ok(None));
    let renewed = host
        .store
        .authorize(owner.scope.principal)
        .expect("host reauthorized");
    assert_ne!(renewed, owner.scope);
    assert_eq!(current(), Some(renewed));
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn principal_scopes_are_independent_and_cannot_control_each_others_tasks() {
    let db = Database::temporary();
    let host = db.create();
    let a = host.client(1);
    let b = host.client(2);
    let request = a.create(10, 20, 30);
    let first = host.service.submit(request.clone()).expect("owner");
    let wrong_profile = Scope {
        profile: ProfileId::new(99).expect("unrelated profile"),
        ..a.scope
    };
    assert_eq!(
        host.service.receipt(wrong_profile, first.request),
        Err(Storage(Unauthorized))
    );
    let borrowed_window = Request {
        scope: b.scope,
        ..request
    };
    assert_eq!(
        host.service.submit(borrowed_window),
        Err(Storage(RequestExpired))
    );
    assert_eq!(host.service.receipt(b.scope, first.request), Ok(None));
    assert_eq!(host.service.task(b.scope, first.task), Ok(None));
    let foreign_remove = b.remove(11, first.task, first.control_version);
    assert_eq!(
        host.service.submit(foreign_remove),
        Err(Planning(PlanError::TaskNotFound))
    );
    let second = host
        .service
        .submit(b.create(10, 20, 31))
        .expect("independent key");
    assert_ne!(first.task, second.task);
    assert_eq!(first.request, second.request);
    assert_eq!(
        host.service.receipt(a.scope, first.request),
        Ok(Some(first))
    );
    assert_eq!(
        host.service.receipt(b.scope, first.request),
        Ok(Some(second))
    );
    assert_eq!(db.totals(), Totals::created(2));
}

#[test]
fn a_new_grant_restores_access_but_cannot_rebind_the_request_window() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let request = owner.create(10, 20, 30);
    let accepted = host
        .service
        .submit(request.clone())
        .expect("accepted while authorized");
    host.store
        .revoke(owner.scope.principal)
        .expect("revoke owner");
    let revoked_version: u64 = db
        .reader()
        .query_row(
            "SELECT authorization FROM principals WHERE principal_id=?1 AND active=0",
            [owner.scope.principal.get()],
            |row| row.get(0),
        )
        .expect("persisted revocation");
    assert_eq!(revoked_version, owner.scope.authorization.get() + 1);
    assert_eq!(
        host.service.submit(request.clone()),
        Err(Storage(Unauthorized))
    );
    assert_eq!(
        host.service.receipt(owner.scope, accepted.request),
        Err(Storage(Unauthorized))
    );
    assert_eq!(
        host.service.task(owner.scope, accepted.task),
        Err(Storage(Unauthorized))
    );

    let renewed = host.client(1);
    assert_eq!(renewed.scope.authorization.get(), revoked_version + 1);
    assert_ne!(renewed.window, request.window);
    assert_eq!(
        host.service.submit(request.clone()),
        Err(Storage(Unauthorized))
    );
    let replay = Request {
        scope: renewed.scope,
        ..request
    };
    assert_eq!(host.service.submit(replay), Ok(accepted));
    let replaced_window = renewed.create(10, 20, 30);
    assert_eq!(
        host.service.submit(replaced_window),
        Err(Storage(RequestConflict))
    );
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn an_expired_window_preserves_a_receipt_but_cannot_accept_new_intent() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let accepted = host
        .service
        .submit(request.clone())
        .expect("accepted before expiry");
    host.close();

    db.advance(10);
    let host = db.reopen();
    assert_eq!(host.service.submit(request), Ok(accepted));
    assert_eq!(
        host.service.submit(client.create(10, 21, 30)),
        Err(Storage(RequestConflict))
    );
    assert_eq!(
        host.service.submit(client.create(11, 20, 31)),
        Err(Storage(RequestExpired))
    );
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn clock_regression_preserves_replay_and_the_original_deadline() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let original = client.create(10, 20, 30);
    let accepted = host
        .service
        .submit(original.clone())
        .expect("accepted before rollback");
    let next = client.create(11, 20, 31);
    host.close();

    db.rewind(1);
    let host = db.reopen();
    assert_eq!(host.service.submit(original), Ok(accepted));
    assert_eq!(
        host.service.submit(next.clone()),
        Err(Storage(ClockRegression))
    );
    assert_eq!(db.totals(), Totals::created(1));

    db.advance(1);
    host.service
        .submit(next)
        .expect("retry at original issue time");
    db.advance(10);
    assert_eq!(
        host.service.submit(client.create(12, 20, 32)),
        Err(Storage(RequestExpired))
    );
    assert_eq!(db.totals(), Totals::created(2));
}
