//! A lost create cannot authorize another user of the same output until
//! the independent exit, successor registration and exclusive drain agree.

use super::*;
use ito_contracts::Totals;
use ito_domain::Desired;
use ito_engine::PlanError;
use ito_ports::{checkpoint::SessionExit, files::DrainLease, store::CommitPlan};
use ito_runtime::ServiceError;

#[test]
fn a_kill_before_the_first_binding_can_release_only_after_an_independent_exit() {
    release(kill("create"), 1);
}

#[test]
fn a_kill_before_the_replacement_binding_can_release_instead_of_restarting() {
    release(kill("restart"), 2);
}

fn release(crash: Lost, executions: u64) {
    let Lost {
        db,
        dir,
        root,
        host,
        client,
        proof,
        lost,
        driver,
    } = crash;
    let task_id = lost.attempt.execution.task;
    let snapshot = || host.snapshot(client.scope, task_id);
    let worker = host.checkpoints(&driver);
    let fresh = driver.session();
    let before = snapshot();
    assert_eq!(before.checkpoint_serial(), None);
    host.service
        .submit(client.remove(7, task_id, before.control_version()))
        .expect("remove");
    let removed = snapshot();
    assert_eq!(removed.desired(), Desired::Removed);
    assert_eq!(removed.creation(), before.creation());
    assert_eq!(removed.revision().get(), before.revision().get() + 1);
    let totals = db.totals();
    assert_eq!((totals.claims, totals.executions), (1, executions));
    assert!(db.stops().is_empty());
    assert_eq!(host.files(&root).release(task_id), Ok(false));
    assert_eq!(
        host.store.check_writers(host.history, &[]),
        Err(StoreFailure::RecoveryRequired)
    );
    assert_eq!(
        host.files(&root).create(client.create(8, 4, 3), &targets()),
        Err(ServiceError::Planning(PlanError::OutputOccupied))
    );
    let group = host.store.manifest(host.history, task_id).expect("base");
    let (exit, _) =
        SessionExit::verify(host.history, &removed, fresh, &driver, &proof).expect("exit");
    let plan = CommitPlan::release_after_exit(&removed, &exit).expect("exit plan");
    let held = DrainLease::acquire(&root, group).expect("busy group");
    // Having an exit plan cannot authorize an ordinary release transaction.
    assert_eq!(
        host.store.release_files(host.history, plan, &held),
        Ok(false)
    );
    let release = || worker.release_after_exit(task_id, fresh, &root, &proof);
    assert_eq!(release(), Ok(false));
    drop(held);
    assert!(matches!(
        SessionExit::verify(
            host.history,
            &removed,
            fresh,
            &driver,
            &exit::Ordinary(&proof)
        ),
        Err(StoreFailure::Unauthorized)
    ));
    during_inventory(&host, lost, || {
        assert_eq!(release(), Err(StoreFailure::StalePlan.into()));
    });
    assert_eq!(snapshot(), removed);
    assert_eq!(db.totals(), totals);

    assert_eq!(release(), Ok(true));
    let tombstone = snapshot();
    assert!(tombstone.is_released());
    assert!(tombstone.writers().is_empty());
    assert_eq!(tombstone.creation(), removed.creation());
    assert_eq!(tombstone.control_version(), removed.control_version());
    assert_eq!(tombstone.revision().get(), removed.revision().get() + 1);
    assert_eq!(release(), Ok(false));
    late_reply(&db, &host, &driver, lost);
    assert_eq!(snapshot(), tombstone);
    assert_eq!(host.store.check_writers(host.history, &[]), Ok(()));
    let released = Totals {
        claims: 0,
        events: totals.events + 1,
        ..totals
    };
    assert_eq!(db.totals(), released);
    drop(worker);
    driver.close().expect("unused successor");
    host.close();
    let reopened = db.reopen();
    assert_eq!(reopened.snapshot(client.scope, task_id), tombstone);
    assert_eq!(reopened.store.check_writers(reopened.history, &[]), Ok(()));
    assert_eq!(db.totals(), released);
    let other = reopened
        .files(&root)
        .create(client.create(9, 4, 3), &targets())
        .expect("same output now free");
    assert_ne!(other.task, task_id);
    assert_eq!(db.totals().claims, 1);
    assert_eq!(reopened.snapshot(client.scope, task_id), tombstone);
    root.close();
    reopened.close();
    dir.close().expect("files");
}
