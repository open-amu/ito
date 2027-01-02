//! Kill the owner with a real native writer attached, before the binding
//! reaches SQLite. The supervisor never supplies that lost reply as proof.

#[path = "creation/release.rs"]
mod release;
#[path = "creation/repeated.rs"]
mod repeated;
#[path = "creation/restart.rs"]
mod restart;
#[path = "creation/restored.rs"]
mod restored;

use super::*;
use ito_domain::{Attempt, CreateAttempt, Creation};
use ito_engine::{checkpoint::plan_restart, plan_dispatch};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, DeliveryStore},
    files::{FileRoot, ManagedDriver, PayloadLease, WriteLease},
    session::DriverSession,
    shutdown::ShutdownStore,
    store::{Claim, Write},
};
use ito_runtime::WorkerError;

pub(super) fn hold(host: &Host, path: &Path, task_id: TaskId, case: &str) -> ! {
    let history = host.history;
    let root = if case == "restart" {
        crash::register_after_kill(path, history.profile)
    } else {
        Root::register(path, history.profile).expect("root")
    };
    let client = host.client(1);
    let snapshot = || host.snapshot(client.scope, task_id);
    let task = snapshot();
    let store = &host.store;
    let claim = Claim::held_by(&task);
    let (driver, attempt, lease) = if case == "create" {
        let driver = register(host, &task, &pieces::metadata(), 64);
        let attempt = CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("first attempt"),
        };
        let plan = plan_dispatch(&task, attempt, claim, None).expect("dispatch");
        let group = store.manifest(history, task_id).expect("manifest");
        let lease = WriteLease::acquire(&root, group).expect("base");
        store
            .dispatch_files(history, plan, &lease, driver.content_id())
            .expect("grant");
        (driver, attempt, lease)
    } else {
        let (choice, base, files) = store.restart_group(history, &task).expect("group");
        #[cfg(windows)]
        crash::drain_after_kill(&root, &base);
        let (session, driver) =
            inheritance::successor(host, &task, choice.manifest_id(), &pieces::metadata());
        let saved = store
            .restart_checkpoint(history, &task)
            .expect("checkpoint")
            .expect("sealed");
        let fresh = store.next_execution(history).expect("new execution");
        let plan = plan_restart(&task, claim, &saved, fresh, session).expect("restart");
        let Write::Restart(attempt, _) = *plan.write() else {
            panic!("missing restart grant")
        };
        let lease = WriteLease::acquire(&root, base.clone()).expect("base");
        let pins = PayloadLease::acquire(&root, base, files).expect("payloads");
        store
            .restart(history, plan, &lease, &pins, driver.content_id())
            .expect("grant");
        pins.into_handle().close().expect("return selection pins");
        (driver, attempt, lease)
    };
    let (base, handle) = lease.into_handle();
    let evidence = driver.create_files(attempt, task.download(), &base, handle);
    let CreateEvidence::Bound(binding) = evidence else {
        panic!("native writer must exist")
    };
    assert_eq!(binding.attempt, attempt);
    assert_eq!(driver.inventory(attempt), Ok(evidence));
    assert_eq!(snapshot().creation(), Creation::Dispatching(attempt.number));
    println!("\n{}", exit::identity(history, driver.session()));
    barrier(binding.id.get())
}

struct Lost {
    db: Database,
    dir: ManagedDir,
    root: Root,
    host: Host,
    client: Client,
    proof: exit::Exit,
    lost: Binding,
    driver: Libtorrent<WriteHandle>,
}

fn kill(case: &str) -> Lost {
    let db = Database::temporary();
    let dir = ManagedDir::new().expect("root");
    let host = db.create();
    let history = host.history;
    let client = host.client(1);
    let root = Root::register(dir.path(), history.profile).expect("register");
    let task_id = host
        .files(&root)
        .create_with_metainfo(
            client.create(1, 2, 3),
            &targets(),
            extract("change").0.metainfo_bytes(),
        )
        .expect("claim")
        .task;
    let group = host.store.manifest(history, task_id).expect("base");
    root.close();
    host.close();
    if case == "restart" {
        interrupt("change", &db, dir.path(), task_id, |_| ());
    }
    let (held, identity) = supervise(case, &db, dir.path(), task_id, |number| {
        matches!(
            WriteHandle::attach(dir.path(), history.profile, &group),
            Err(StoreFailure::Busy)
        )
        .then_some(number)
    });
    let host = db.reopen_after_kill();
    let client = host.client(1);
    let task = host.snapshot(client.scope, task_id);
    let execution = task.execution();
    let original = execution.session;
    assert_eq!(identity, Some(exit::identity(history, original)));
    let proof = exit::Exit::reaped(history, original);
    let Creation::Uncertain(number) = task.creation() else {
        panic!("missing create inventory")
    };
    let attempt = CreateAttempt { execution, number };
    let lost = Binding {
        attempt,
        id: BindingId::new(held.expect("exclusive writer").get()).expect("lost binding"),
    };
    let root = crash::register_after_kill(dir.path(), history.profile);
    crash::drain_after_kill(&root, &group);
    let (_, driver) = inheritance::successor(
        &host,
        &task,
        ManifestId::new(71).expect("layout"),
        &pieces::metadata(),
    );
    assert!(task.writers().is_empty());
    assert_eq!(
        host.store.check_writers(history, &[]),
        Err(StoreFailure::RecoveryRequired)
    );
    assert_eq!(host.delivery(&driver).pending(task_id), Ok(vec![attempt]));
    assert_eq!(
        host.delivery(&driver).inventory(attempt),
        Err(WorkerError::DriverNotBuilt(original))
    );
    assert_eq!(host.snapshot(client.scope, task_id), task);
    Lost {
        db,
        dir,
        root,
        host,
        client,
        proof,
        lost,
        driver,
    }
}

// A lookup in progress can still produce contradictory evidence. Neither
// exit transaction may supersede it until the worker returns its ticket.
fn during_inventory(host: &Host, lost: Binding, check: impl FnOnce()) {
    let ticket = host
        .store
        .claim_inventory(host.history, lost.attempt)
        .expect("claim")
        .expect("lookup due");
    check();
    host.store.relinquish(ticket).expect("still active");
}

fn late_reply(db: &Database, host: &Host, driver: &Libtorrent<WriteHandle>, lost: Binding) {
    let delivery = host.delivery(driver);
    let attempt = lost.attempt;
    let retired: bool = db
        .reader()
        .query_row(
            "SELECT status='cancelled' AND claimed=0 FROM inventories
             WHERE execution_id=?1 AND attempt=?2",
            [attempt.execution.id.get(), attempt.number.get()],
            |row| row.get(0),
        )
        .expect("retired lookup");
    assert!(retired);
    for _ in 0..2 {
        assert_eq!(
            delivery.observe(CreateEvidence::Bound(lost)),
            Err(WorkerError::UnmatchedEvidence)
        );
    }
    let count: u64 = db
        .reader()
        .query_row(
            "SELECT count(*) FROM unmatched_creates
             WHERE execution_id=?1 AND attempt=?2 AND kind='bound' AND detail=?3",
            [
                lost.attempt.execution.id.get(),
                lost.attempt.number.get(),
                lost.id.get(),
            ],
            |row| row.get(0),
        )
        .expect("isolated once");
    assert_eq!(count, 1);
    assert_eq!(delivery.pending(lost.attempt.execution.task), Ok(vec![]));
    assert!(db.stops().is_empty());
}
