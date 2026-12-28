//! Dispatch eligibility and distinct no-writer outcomes at the process boundary.

use ito_contracts::{Database, fake};
use ito_domain::{Creation, DomainError, RejectionCode};
use ito_engine::PlanError;
use ito_ports::acceptance::EngineService;
use ito_runtime::WorkerError;

use super::{driver::Writer, intercept_dispatch, peer::Peer};

const NOT_READY: WorkerError = WorkerError::Planning(PlanError::Domain(DomainError::NotReady));

#[test]
fn a_killed_ready_task_dispatches_once_with_its_original_per_task_session() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    host.close();
    let mut child = Peer::start("ready", &db.path());
    let committed = child.request(&format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial
    ));
    child.crash();
    let host = db.reopen_after_kill();
    let accepted = host
        .service
        .receipt(client.scope, request.command.id())
        .expect("grant")
        .expect("durable receipt");
    let ready = host.snapshot(client.scope, accepted.task);
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(db.totals(), ito_contracts::Totals::created(1));
    let session = ito_runtime::registration_session(host.history, &ready, None).expect("register");
    assert_eq!(session.instance.get(), accepted.task.get());
    assert_eq!(
        committed,
        format!("{} {}", session.instance.get(), session.epoch.get())
    );
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(session, root.path());
    let attempt = host
        .delivery(&writer)
        .dispatch(accepted.task)
        .expect("dispatch");
    assert_eq!(attempt.execution, ready.execution());
    assert_eq!(writer.calls(), 1);
    let bound = host.snapshot(client.scope, accepted.task);
    assert!(matches!(bound.creation(), Creation::Bound(..)));
    host.close();
    let reopened = db.reopen();
    assert_eq!(reopened.snapshot(client.scope, accepted.task), bound);
    assert_eq!(
        reopened.delivery(&writer).dispatch(accepted.task),
        Err(NOT_READY)
    );
    assert_eq!(writer.calls(), 1);
}

#[test]
fn removal_before_dispatch_never_contacts_the_writer() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, root.path());
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted");
    host.service
        .submit(client.remove(11, first.task, first.control_version))
        .expect("remove");
    assert_eq!(host.delivery(&writer).dispatch(first.task), Err(NOT_READY));
    assert_eq!(writer.calls(), 0);
    let state = host.snapshot(client.scope, first.task);
    assert_eq!(state.creation(), Creation::Superseded);
    assert!(
        host.recovery(&writer)
            .release(first.task)
            .expect("no possible writers")
    );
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
    let task = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted")
        .task;
    assert_eq!(writer.request("reject"), "ok");
    let rejected = host
        .delivery(&writer)
        .dispatch(task)
        .expect("refused by driver");
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Rejected(
            rejected.number,
            RejectionCode::new(7).expect("stable reason")
        )
    );
    assert_eq!(host.delivery(&writer).dispatch(task), Err(NOT_READY));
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
    let task = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accepted")
        .task;
    assert_eq!(writer.request("interrupt"), "ok");
    let first = host
        .delivery(&writer)
        .dispatch(task)
        .expect("lost response");
    let before = host.snapshot(client.scope, task);
    assert_eq!(before.creation(), Creation::Uncertain(first.number));
    assert!(
        !host
            .delivery(&writer)
            .inventory(first)
            .expect("no evidence")
    );
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(host.delivery(&writer).dispatch(task), Err(NOT_READY));
    assert_eq!(writer.calls(), 1);
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(host.delivery(&writer).pending(task), Ok(vec![]));
    assert_eq!(
        writer.request(&format!("terminate {}", fake::key(first))),
        "ok"
    );
    host.delivery(&writer)
        .resume_inventory(first)
        .expect("new evidence");
    assert!(
        host.delivery(&writer)
            .inventory(first)
            .expect("authoritative record")
    );
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Ready
    );
    let second = host.delivery(&writer).dispatch(task).expect("new delivery");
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
    let host = db.reopen_after_kill();
    assert_eq!(host.delivery(&writer).pending(task), Ok(vec![attempt]));
    assert_eq!(host.delivery(&writer).inventory(attempt), Ok(false));
    assert_eq!(
        host.snapshot(client.scope, task).creation(),
        Creation::Uncertain(attempt.number)
    );
    assert_eq!(host.delivery(&writer).dispatch(task), Err(NOT_READY));
    assert_eq!(writer.calls(), 0);
    assert_eq!(db.totals().claims, 1);
}
