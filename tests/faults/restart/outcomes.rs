//! Dispatch eligibility and distinct no-writer outcomes at the process boundary.

use ito_contracts::{Database, fake};
use ito_domain::{Creation, RejectionCode, TransitionError};
use ito_engine::PlanError;
use ito_ports::acceptance::EngineService;
use ito_runtime::{DeliveryError, Dispatcher};

use super::{driver::Writer, intercept_dispatch};

const NOT_READY: DeliveryError =
    DeliveryError::Planning(PlanError::Transition(TransitionError::NotReady));

#[test]
fn removal_before_dispatch_never_contacts_the_writer() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted");
    host.service
        .submit(client.remove(11, first.task, first.control_version))
        .expect("remove");
    assert_eq!(dispatcher.dispatch(first.task, &writer), Err(NOT_READY));
    assert_eq!(writer.calls(), 0);
    let state = host.snapshot(client.scope, first.task);
    assert_eq!(state.creation(), Creation::Superseded);
    assert!(dispatcher.release(first.task).expect("no possible writers"));
    assert_eq!(db.totals().claims, 0);
    assert_eq!(root.path().read_dir().expect("outputs").count(), 0);
}

#[test]
fn a_definitive_refusal_closes_the_action_and_never_starts_a_writer() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let task = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted")
        .task;
    assert_eq!(writer.request("reject"), "ok");
    let rejected = dispatcher
        .dispatch(task, &writer)
        .expect("refused by driver");
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Rejected(
            rejected.number,
            RejectionCode::new(7).expect("stable reason")
        )
    );
    assert_eq!(dispatcher.dispatch(task, &writer), Err(NOT_READY));
    assert_eq!(writer.calls(), 1);
    assert_eq!(root.path().read_dir().expect("outputs").count(), 0);
}

#[test]
fn a_miss_cannot_retry_but_a_completed_negative_ledger_entry_can() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let task = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted")
        .task;
    assert_eq!(writer.request("interrupt"), "ok");
    let first = dispatcher.dispatch(task, &writer).expect("lost response");
    let before = host.snapshot(client.scope, task);
    assert_eq!(before.creation(), Creation::Uncertain(first.number));
    assert!(!dispatcher.inventory(first, &writer).expect("no evidence"));
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(dispatcher.dispatch(task, &writer), Err(NOT_READY));
    assert_eq!(writer.calls(), 1);
    host.close();

    let host = db.reopen();
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(dispatcher.pending(task), Ok(vec![]));
    assert_eq!(
        writer.request(&format!("terminate {}", fake::key(first))),
        "ok"
    );
    dispatcher.resume_inventory(first).expect("new evidence");
    assert!(
        dispatcher
            .inventory(first, &writer)
            .expect("authoritative record")
    );
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Ready
    );
    let second = dispatcher.dispatch(task, &writer).expect("new delivery");
    assert!(second.number.get() > first.number.get());
    assert_eq!(writer.calls(), 2);
    assert!(
        matches!(host.snapshot(client.scope, task).creation(), Creation::Bound(n, _) if n == second.number)
    );
}

#[test]
fn crash_before_delivery_still_requires_proof_that_the_call_never_ran() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let task = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("create")
        .task;
    let initial = host.snapshot(client.scope, task);
    host.close();

    let (engine, attempt, _undelivered) = intercept_dispatch(&db, client, &initial);
    engine.crash();
    let host = db.reopen();
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    assert_eq!(dispatcher.pending(task), Ok(vec![attempt]));
    assert_eq!(dispatcher.inventory(attempt, &writer), Ok(false));
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Uncertain(attempt.number)
    );
    assert_eq!(dispatcher.dispatch(task, &writer), Err(NOT_READY));
    assert_eq!(writer.calls(), 0);
    assert_eq!(db.totals().claims, 1);
}
