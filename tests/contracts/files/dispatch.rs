//! A durable dispatch requires the physical pin and the original execution.
//! Failed verification or failed commit leaves all files untouched.

#[path = "shutdown.rs"]
mod shutdown;

use super::*;
use ito_domain::Attempt;
use ito_engine::plan_dispatch;
use ito_ports::files::WriteLease;
use ito_ports::store::Claim;

#[test]
fn ordinary_delivery_and_foreign_leases_cannot_authorize_a_managed_dispatch() {
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    assert_eq!(
        host.delivery(&driver).dispatch(first.task),
        Err(WorkerError::Storage(StoreFailure::InvalidPlan))
    );
    let other = host
        .files(&root)
        .create(client.create(5, 4, 6), &targets())
        .expect("other group");
    let ready = host.snapshot(client.scope, other.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let plan = plan_dispatch(&ready, attempt, Claim::held_by(&ready), None).expect("eligible");
    let lease = WriteLease::acquire(&root, group).expect("different group");
    assert_eq!(
        host.store.dispatch_files(host.history, plan, &lease, None),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(db.totals(), Totals::created(2));
}

#[test]
fn removal_during_pinning_supersedes_the_uncommitted_plan() {
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let ready = host.snapshot(client.scope, first.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let plan = plan_dispatch(&ready, attempt, Claim::held_by(&ready), None).expect("eligible");
    let lease = WriteLease::acquire(&root, group).expect("pinned");
    remove(&host, client, first);
    assert_eq!(
        host.store.dispatch_files(host.history, plan, &lease, None),
        Err(StoreFailure::StalePlan)
    );
    let driver = Driver::new(&host);
    assert!(
        host.delivery(&driver)
            .dispatch_files(first.task, &root)
            .is_err()
    );
    assert!(driver.held.lock().expect("driver").is_none());
    assert_eq!(host.files(&root).release(first.task), Ok(false));
    drop(lease);
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
}

#[test]
fn failure_to_append_the_dispatch_event_drops_all_pins_without_calling_the_driver() {
    let (db, host, client, dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    let conn = Connection::open(db.path()).expect("fault");
    conn.execute_batch(
        "CREATE TRIGGER fail_dispatch BEFORE INSERT ON events WHEN NEW.kind='dispatch'
        BEGIN SELECT RAISE(ABORT,'failed'); END;",
    )
    .expect("inject");
    assert!(
        host.delivery(&driver)
            .dispatch_files(first.task, &root)
            .is_err()
    );
    assert_eq!(db.totals(), Totals::created(1));
    root.drain(&group).expect("no handle leaked").close();
    assert_eq!(
        fs::metadata(dir.path().join(group.name()).join("data/payload"))
            .expect("kept")
            .len(),
        0
    );
    assert!(driver.held.lock().expect("driver").is_none());
    conn.execute_batch("DROP TRIGGER fail_dispatch")
        .expect("restore");
    host.delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("retry");
    driver.stop();
}

#[test]
fn replacing_one_control_file_blocks_dispatch_but_not_safe_release() {
    let (db, host, client, dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let path = dir.path().join(group.name()).join(".resume");
    fs::rename(&path, path.with_extension("kept")).expect("move");
    fs::write(&path, b"foreign").expect("replacement");
    let driver = Driver::new(&host);
    assert!(
        host.delivery(&driver)
            .dispatch_files(first.task, &root)
            .is_err()
    );
    assert_eq!(db.totals(), Totals::created(1));
    remove(&host, client, first);
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(fs::read(path).expect("retained"), b"foreign");
    assert_eq!(counts(&db), (1, 2, 0));
}

#[test]
fn a_dispatch_pinned_after_release_is_stale_even_when_original_files_remain() {
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let ready = host.snapshot(client.scope, first.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let plan = plan_dispatch(&ready, attempt, Claim::held_by(&ready), None).expect("eligible");
    // Another worker removed and drained the group between manifest read
    // and native pin. The original files still exist under the old token.
    remove(&host, client, first);
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    let stale = WriteLease::acquire(&root, group).expect("retained files");
    assert_eq!(
        host.store.dispatch_files(host.history, plan, &stale, None),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(counts(&db), (1, 2, 0));
    assert_eq!(db.totals().events, 3);
    assert!(host.snapshot(client.scope, first.task).is_released());
}
