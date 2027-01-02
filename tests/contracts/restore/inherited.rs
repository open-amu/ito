//! Execution and reservation lifetimes across backup activation.

use ito_contracts::Database;
use ito_domain::{Creation, DomainError};
use ito_engine::plan_dispatch;
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, EngineService},
    store::{Claim, CommitPlan},
};
use ito_sqlite::StoreError;

#[test]
fn an_inherited_ready_execution_cannot_reissue_a_lost_attempt() {
    let source = Database::temporary();
    let backup = Database::temporary();
    let host = source.create();
    let owner = host.client(1);
    let receipt = host
        .service
        .submit(owner.create(10, 20, 30))
        .expect("accept");
    let ready = host.snapshot(owner.scope, receipt.task);
    let admin = CommitPlan::restore_hold(&ready)
        .expect("plan")
        .expect("new hold");
    assert!(matches!(
        host.store.commit_transition(host.history, admin),
        Err(StoreError::InvalidPlan)
    ));
    host.store
        .backup(&backup.path())
        .expect("backup before dispatch");
    let (_, attempt) = host.dispatch(&ready, 1);
    let stale =
        plan_dispatch(&ready, attempt, Claim::held_by(&ready), None).expect("pre-restore plan");
    host.close();

    let restored = backup.restore();
    let current = restored.client(1);
    let held = restored.snapshot(current.scope, receipt.task);
    assert_eq!(held.creation(), Creation::Ready);
    assert!(held.is_frozen());
    assert_eq!(
        plan_dispatch(&held, attempt, Claim::held_by(&held), None),
        Err(DomainError::NotReady.into())
    );
    assert!(matches!(
        restored.store.commit_transition(restored.history, stale),
        Err(StoreError::StalePlan)
    ));
    let recorded:bool = backup.reader().query_row(
        "SELECT kind='restore_hold' AND frozen=1 AND revision=?1 FROM events WHERE task_id=?2 ORDER BY seq DESC LIMIT 1",
        [held.revision().get(),receipt.task.get()],|row|row.get(0)).expect("durable hold event");
    assert!(recorded);
    restored.close();

    let reopened = backup.reopen_at(current.scope.epoch);
    assert_eq!(reopened.snapshot(current.scope, receipt.task), held);
    reopened
        .service
        .submit(current.remove(11, receipt.task, receipt.control_version))
        .expect("removal remains possible");
    let removed = reopened.snapshot(current.scope, receipt.task);
    assert!(removed.is_frozen());
    assert_eq!(removed.creation(), Creation::Superseded);
    assert_eq!(backup.totals().claims, 1);
}

#[test]
fn a_reservation_in_the_backup_cannot_assign_the_old_identity() {
    let source = Database::temporary();
    let backup = Database::temporary();
    let host = source.create();
    let request = host.client(1).create(10, 20, 30);
    let Admission::Create {
        task, execution, ..
    } = host.store.prepare(request.clone()).expect("prepare")
    else {
        unreachable!("fresh request")
    };
    host.store
        .backup(&backup.path())
        .expect("snapshot with a reservation");
    let lost = host.service.submit(request).expect("accept after backup");
    assert_eq!(lost.task, task);
    host.close();

    let restored = backup.restore();
    let owner = restored.client(1);
    let fresh = restored
        .service
        .submit(owner.create(10, 21, 31))
        .expect("unseen key");
    assert_ne!(fresh.task, task);
    assert_ne!(
        restored.snapshot(owner.scope, fresh.task).execution().id,
        execution
    );
}
