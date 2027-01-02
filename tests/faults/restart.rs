//! T03. The controller owns both processes so killing the engine cannot
//! accidentally terminate the only writer or close its file handles.

#[path = "restart/backup.rs"]
mod backup;
#[path = "restart/driver.rs"]
mod driver;
#[path = "restart/groups.rs"]
mod groups;
#[path = "restart/outcomes.rs"]
mod outcomes;
#[path = "restart/page.rs"]
mod page;
#[path = "restart/peer.rs"]
mod peer;
#[path = "restart/stop.rs"]
mod stop;
#[path = "restart/stop_pages.rs"]
mod stop_pages;

use ito_contracts::{Client, Database, Totals, fake};
use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, Creation, Desired, Generation, Task};
use ito_engine::PlanError;
use ito_ports::{acceptance::EngineService, delivery::CreateEvidence, store::StoreFailure};
use ito_runtime::{ServiceError, WorkerError};

use driver::Writer;
use peer::Peer;

#[test]
fn remove_during_create_survives_restart() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let create = client.create(10, 20, 30);
    host.service
        .submit(create.clone())
        .expect("discard first receipt");
    let first = host
        .service
        .submit(create.clone())
        .expect("replay creation");
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(
        host.service.submit(client.create(10, 21, 30)),
        Err(ServiceError::Storage(StoreFailure::RequestConflict)),
    );
    let initial = host.snapshot(client.scope, first.task);
    let root = tempfile::tempdir().expect("managed output");
    let writer = Writer::start(host.session, root.path());
    host.close();

    let (mut engine, attempt, request) = intercept_dispatch(&db, client, &initial);
    assert_eq!(writer.request(&request), "bound 90");
    stop::assert_open(root.path(), initial.download().output, 0);
    stop::assert_open(root.path(), initial.download().output, 1);

    // Never forward the create answer. A second command must nevertheless commit.
    assert_eq!(engine.request("remove"), "removed 3");
    assert_eq!(db.totals().receipts, 2);
    assert_eq!(db.totals().claims, 1);
    engine.crash();
    assert_eq!(
        writer.request(&format!("append {}", fake::key(attempt))),
        "ok"
    );
    stop::assert_open(root.path(), initial.download().output, 0);

    let host = db.reopen_after_kill();
    let uncertain = host.snapshot(client.scope, first.task);
    assert_eq!(uncertain.desired(), Desired::Removed);
    assert_eq!(uncertain.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(uncertain.revision().get(), 4);
    assert_eq!(
        host.service.submit(client.create(12, 21, 30)),
        Err(ServiceError::Planning(PlanError::OutputOccupied))
    );
    assert!(
        !host
            .recovery(&writer)
            .release(first.task)
            .expect("retained claim")
    );
    assert_eq!(
        host.delivery(&writer).pending(first.task),
        Ok(vec![attempt])
    );
    assert!(
        host.delivery(&writer)
            .inventory(attempt)
            .expect("reconcile")
    );
    assert_eq!(host.delivery(&writer).pending(first.task), Ok(vec![]));
    let binding = Binding {
        attempt,
        id: BindingId::new(90).expect("writer lifetime"),
    };
    let bound = host.snapshot(client.scope, first.task);
    assert_eq!(
        bound.creation(),
        Creation::Bound(attempt.number, binding.id)
    );
    assert_eq!(bound.desired(), Desired::Removed);
    assert_eq!(db.stops(), [90]);
    let mut foreign = binding;
    foreign.attempt.execution.generation = Generation::new(2).expect("another generation");
    assert_eq!(
        host.delivery(&writer)
            .observe(CreateEvidence::Bound(foreign)),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert!(
        !host
            .delivery(&writer)
            .observe(CreateEvidence::Bound(binding))
            .expect("duplicate")
    );
    assert_eq!(host.snapshot(client.scope, first.task), bound);
    stop::drain(
        &host,
        &writer,
        binding,
        root.path(),
        initial.download().output,
    );
    assert!(host.recovery(&writer).release(first.task).expect("drained"));
    host.close();

    let host = db.reopen();
    let final_task = host.snapshot(client.scope, first.task);
    assert!(final_task.is_released());
    assert_eq!(db.totals().claims, 0);
    assert_eq!(writer.calls(), 1);
    assert_eq!(host.service.submit(create), Ok(first));
    let remove = client.remove(11, first.task, first.control_version);
    let receipt = host.service.submit(remove).expect("replay removal");
    assert_ne!(receipt.operation, first.operation);
    assert_eq!((receipt.revision.get(), receipt.sequence.get()), (3, 3));
    assert_eq!(db.totals().receipts, 2);
    replay(&db, &final_task);
    host.service
        .submit(client.create(12, 21, 30))
        .expect("reuse synthetic claim");
}

fn intercept_dispatch(
    db: &Database,
    client: Client,
    initial: &Task,
) -> (Peer, CreateAttempt, String) {
    let mut engine = Peer::start("engine", &db.path());
    let request = engine.request(&format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial,
    ));
    // No writer has seen this request yet. Transaction B must already be visible.
    let number = db
        .reader()
        .query_row(
            "SELECT last_attempt FROM outbox WHERE kind='create' AND state='dispatching'",
            [],
            |row| row.get(0),
        )
        .expect("committed dispatch before driver entry");
    let attempt = CreateAttempt {
        execution: initial.execution(),
        number: Attempt::new(number).expect("dispatch number"),
    };
    assert_eq!(request, fake::create(attempt, initial.download()));
    (engine, attempt, request)
}

fn replay(db: &Database, task: &Task) {
    let reader = db.reader();
    let mut query = reader
        .prepare(
            "SELECT seq,revision,control_version,kind,desired,creation,released FROM events
             WHERE task_id=?1 ORDER BY seq",
        )
        .expect("event replay");
    let mut events = query
        .query([task.execution().task.get()])
        .expect("task history");
    let mut last = 0;
    for (kind, desired, creation, version) in [
        ("create", "run", "ready", 1),
        ("dispatch", "run", "dispatching", 1),
        ("remove", "removed", "dispatching", 2),
        ("uncertain", "removed", "uncertain", 2),
        ("bound", "removed", "bound", 2),
        ("released", "removed", "bound", 2),
    ] {
        let row = events.next().expect("read event").expect("event exists");
        last += 1;
        assert_eq!(row.get::<_, u64>(0).expect("sequence"), last);
        assert_eq!(row.get::<_, u64>(1).expect("revision"), last);
        assert_eq!(row.get::<_, u64>(2).expect("control"), version);
        assert_eq!(row.get::<_, String>(3).expect("event kind"), kind);
        assert_eq!(row.get::<_, String>(4).expect("intent"), desired);
        assert_eq!(row.get::<_, String>(5).expect("creation"), creation);
        assert_eq!(row.get::<_, bool>(6).expect("released"), kind == "released");
    }
    assert!(events.next().expect("end of stream").is_none());
    assert_eq!(task.revision().get(), last);
    assert_eq!(task.control_version().get(), 2);
    assert_eq!(task.desired(), Desired::Removed);
}
