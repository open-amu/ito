//! T01. Current authority and store epoch are prerequisites even for a matching receipt.

use ito_contracts::{Database, Totals};
use ito_engine::PlanError;
use ito_ports::{
    service::{EngineService, ProfileId, Request, Scope},
    store::StoreFailure::{RequestConflict, RequestExpired, Unauthorized},
};
use ito_runtime::ServiceError::{Planning, Storage};

#[test]
fn principal_scopes_are_independent_and_cannot_control_each_others_tasks() {
    let db = Database::temporary();
    let host = db.create();
    let a = host.client(1);
    let b = host.client(2);
    let request = a.create(10, 20, 30);
    let first = host.service.submit(request).expect("owner");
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
        .submit(request)
        .expect("accepted while authorized");
    host.store
        .revoke(owner.scope.principal)
        .expect("revoke owner");
    assert_eq!(host.service.submit(request), Err(Storage(Unauthorized)));
    assert_eq!(
        host.service.receipt(owner.scope, accepted.request),
        Err(Storage(Unauthorized))
    );
    assert_eq!(
        host.service.task(owner.scope, accepted.task),
        Err(Storage(Unauthorized))
    );

    let renewed = host.client(1);
    assert_ne!(renewed.scope.authorization, owner.scope.authorization);
    assert_ne!(renewed.window, request.window);
    assert_eq!(host.service.submit(request), Err(Storage(Unauthorized)));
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
        .submit(request)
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
