//! An isolated backup retains evidence but never inherits delivery permission.

use ito_contracts::{Database, Totals, writer};
use ito_engine::reconcile_create;
use ito_ports::{
    driver::CreateEvidence::OutcomeUnknown,
    service::{EngineService, Request},
    store::StoreFailure::WrongEpoch,
};
use ito_runtime::ServiceError::Storage;
use ito_sqlite::StoreError;

#[test]
fn stale_history_cannot_change_a_matching_snapshot_or_acquire_its_inventory() {
    let source = Database::temporary();
    let backup = Database::temporary();
    let host = source.create();
    let client = host.client(1);
    let accepted = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let ready = host.snapshot(client.scope, accepted.task);
    let (sent, attempt) = host.dispatch(&ready, 1);
    let lost = host.observe(&sent, OutcomeUnknown(attempt));
    let history = client.scope.history();
    let late = reconcile_create(&lost, writer(attempt, 9))
        .expect("valid binding")
        .expect("new evidence");
    host.store.backup(&backup.path()).expect("online backup");
    host.close();

    let restored = backup.restore();
    let current = restored.client(1);
    assert_eq!(restored.snapshot(current.scope, accepted.task), lost);
    let before = backup.totals();
    assert!(matches!(
        restored.store.commit_transition(history, late),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        restored.store.lease_inventory(history, attempt),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        restored.store.resume_inventory(history, attempt),
        Err(StoreError::WrongEpoch)
    ));
    assert_eq!(restored.snapshot(current.scope, accepted.task), lost);
    assert_eq!(backup.totals(), before);
    assert!(
        restored
            .store
            .lease_inventory(current.scope.history(), attempt)
            .expect("current epoch")
            .is_some()
    );
}

#[test]
fn restored_history_does_not_accept_or_replay_old_keys() {
    let source = Database::temporary();
    let backup = Database::temporary();
    let host = source.create();
    let owner = host.client(1);
    let request = owner.create(10, 20, 30);
    let accepted = host.service.submit(request).expect("included in backup");
    host.store
        .backup(&backup.path())
        .expect("consistent live backup");
    let missing = owner.create(11, 20, 31);
    host.service.submit(missing).expect("after backup");
    host.close();

    let restored = backup.restore();
    let new_epoch = restored.history.epoch;
    assert_ne!(new_epoch, accepted.epoch);
    let renewed = restored.client(1);
    assert_eq!(renewed.scope.epoch, new_epoch);
    assert_eq!(restored.service.submit(request), Err(Storage(WrongEpoch)));
    assert_eq!(restored.service.submit(missing), Err(Storage(WrongEpoch)));
    assert_eq!(
        restored.service.receipt(renewed.scope, accepted.request),
        Err(Storage(WrongEpoch))
    );
    assert_eq!(
        restored.service.submit(renewed.create(10, 20, 30)),
        Err(Storage(WrongEpoch))
    );
    let old_window = Request {
        scope: renewed.scope,
        ..missing
    };
    assert_eq!(
        restored.service.submit(old_window),
        Err(Storage(WrongEpoch))
    );
    assert_eq!(backup.totals(), Totals::created(1));
    let fresh = restored
        .service
        .submit(renewed.create(12, 20, 31))
        .expect("new epoch and key");
    assert_eq!(fresh.epoch, new_epoch);
    assert_eq!(backup.totals(), Totals::created(2));
}

#[test]
fn a_window_issued_after_backup_cannot_be_replayed_using_new_authorization() {
    let source = Database::temporary();
    let backup = Database::temporary();
    let host = source.create();
    host.client(1);
    host.store.backup(&backup.path()).expect("snapshot");
    let after_snapshot = host.client(1);
    let lost = after_snapshot.create(12, 20, 32);
    host.service
        .submit(lost)
        .expect("not present in the backup");
    host.close();

    let restored = backup.restore();
    // Both databases allocated the next local window number to this principal.
    let current = restored.client(1);
    assert_eq!(current.window.serial, lost.window.serial);
    assert_ne!(current.window.history, lost.window.history);
    let retry = Request {
        scope: current.scope,
        ..lost
    };
    assert_eq!(restored.service.submit(retry), Err(Storage(WrongEpoch)));
    assert_eq!(backup.totals(), Totals::default());
    restored
        .service
        .submit(current.create(13, 20, 32))
        .expect("new window is usable");
}
