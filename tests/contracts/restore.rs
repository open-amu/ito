//! An isolated backup retains evidence but never inherits delivery permission.

#[path = "restore/inherited.rs"]
mod inherited;

use ito_contracts::{Database, Totals, writer};
use ito_domain::{Desired, DomainError};
use ito_engine::{PlanError, reconcile_create};
use ito_ports::{
    acceptance::{EngineService, Request},
    delivery::{CreateEvidence::OutcomeUnknown, DeliveryStore},
    recovery::{ProfileInventory, RecoveryStore},
    store::StoreFailure::WrongEpoch,
};
use ito_runtime::ServiceError::{Planning, Storage};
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
    let frozen = lost.freeze_after_restore().expect("inherited execution");
    assert!(frozen.is_frozen());
    assert_eq!(frozen.control_version(), lost.control_version());
    assert_eq!(frozen.revision().get(), lost.revision().get() + 1);
    assert_eq!(restored.snapshot(current.scope, accepted.task), frozen);
    let before = backup.totals();
    assert!(matches!(
        restored.store.commit_transition(history, late),
        Err(StoreError::WrongEpoch)
    ));
    assert!(matches!(
        restored.store.claim_inventory(history, attempt),
        Err(WrongEpoch)
    ));
    assert!(matches!(
        restored.store.resume_inventory(history, attempt),
        Err(StoreError::WrongEpoch)
    ));
    assert_eq!(restored.snapshot(current.scope, accepted.task), frozen);
    assert_eq!(backup.totals(), before);
    assert!(
        restored
            .store
            .claim_inventory(current.scope.history(), attempt)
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
    let accepted = host
        .service
        .submit(request.clone())
        .expect("included in backup");
    host.store
        .backup(&backup.path())
        .expect("consistent live backup");
    let missing = owner.create(11, 20, 31);
    let absent = host.service.submit(missing.clone()).expect("after backup");
    let lost = host.snapshot(owner.scope, absent.task);
    let (_, attempt) = host.dispatch(&lost, 1);
    host.close();

    let restored = backup.restore();
    let new_epoch = restored.history.epoch;
    assert_ne!(new_epoch, accepted.epoch);
    let renewed = restored.client(1);
    assert_eq!(renewed.scope.epoch, new_epoch);
    assert_eq!(restored.service.submit(request), Err(Storage(WrongEpoch)));
    assert_eq!(
        restored.service.submit(missing.clone()),
        Err(Storage(WrongEpoch))
    );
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
    assert_eq!(
        backup.totals(),
        Totals {
            events: 2,
            ..Totals::created(1)
        }
    );
    let fresh = restored
        .service
        .submit(renewed.create(12, 21, 32))
        .expect("new epoch and key");
    assert_eq!(fresh.epoch, new_epoch);
    assert_eq!(
        backup.totals(),
        Totals {
            events: 3,
            ..Totals::created(2)
        }
    );
    let ready = restored.snapshot(renewed.scope, fresh.task);
    assert_ne!(fresh.task, absent.task);
    assert_ne!(ready.execution().id, lost.execution().id);
    assert_eq!(ready.execution().session, lost.execution().session);
    assert_eq!(
        restored
            .service
            .submit(renewed.remove(13, absent.task, absent.control_version)),
        Err(Planning(PlanError::TaskNotFound))
    );
    assert_eq!(ready.desired(), Desired::Run);
    assert_eq!(restored.snapshot(renewed.scope, fresh.task), ready);
    // This test has no live driver. The earlier simulated delivery was
    // independently ruled out before enabling the restored profile.
    let watermark = restored
        .store
        .recovery_watermark(restored.history)
        .expect("watermark")
        .expect("profile-wide recovery barrier");
    assert!(
        restored
            .store
            .verify_inventory(
                restored.history,
                watermark,
                ProfileInventory {
                    history: restored.history,
                    sessions: vec![restored.session],
                    writers: vec![],
                }
            )
            .expect("verify all original sessions")
    );
    let (sent, _) = restored.dispatch(&ready, 1);
    assert_eq!(
        reconcile_create(&sent, writer(attempt, 9)),
        Err(DomainError::StaleExecution.into())
    );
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
        .submit(lost.clone())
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
