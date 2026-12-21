//! Verify every boundary before a grant, including a failed event append
//! and a pause accepted after fencing but before an upload can be sent.

use super::*;
use rusqlite::Connection;

#[test]
fn failed_fences_and_aborted_event_writes_never_move_the_setting_or_send_a_grant() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    let ready = t.snapshot();
    d.failure.set(Some(StoreFailure::Unavailable));
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    let db = Connection::open(t.db.path()).expect("maintenance");
    db.execute_batch(
        "CREATE TRIGGER abort_grant BEFORE INSERT ON events WHEN NEW.kind='sharing_enable'
                        BEGIN SELECT RAISE(ABORT,'rollback'); END;",
    )
    .expect("inject failure");
    assert!(worker.drive_sharing(b).is_err());
    assert_eq!(t.snapshot(), ready);
    assert_eq!(events(&t), ["sharing_configured"]);
    assert_eq!(latest(&t), None);
    assert!(d.sharing.sends.borrow().is_empty());
    assert_eq!(
        db.query_row("SELECT count(*) FROM checkpoints", [], |r| r
            .get::<_, u64>(0))
            .expect("slot count"),
        1
    );
    db.execute_batch("DROP TRIGGER abort_grant")
        .expect("permit append");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert_eq!(latest(&t).expect("grant").serial().get(), 2);
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_new_control_version_discards_the_old_grant_and_pause_racing_with_a_grant_wins() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    let policy = Always(SharingGoal::CONTINUOUS);
    worker.configure_sharing(b, policy.clone()).expect("policy");
    d.intercept(pause);
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert!(d.sharing.sends.borrow().is_empty());
    assert_eq!(events(&t), ["sharing_configured"]);
    let controls = t.host.controls(&t.driver);
    assert_eq!(controls.drive(b), Ok(Progress::Applied));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert!(!latest(&t).expect("disabled").enabled());
    t.host
        .service
        .submit(
            t.client
                .resume(4, b.attempt.execution.task, t.snapshot().control_version()),
        )
        .expect("resume");
    assert_eq!(latest(&t), None);
    assert_eq!(controls.drive(b), Ok(Progress::Applied));
    assert_eq!(worker.sharing_policy(b), Ok(policy));
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert_eq!(d.sharing.inspections.get(), 0);
    assert_eq!(
        events(&t),
        ["sharing_configured", "sharing_disable", "sharing_enable"]
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_changed_dialect_a_foreign_history_or_an_uncommitted_policy_never_enables_uploads() {
    use ito_engine::{checkpoint::sample_capture, sharing::plan_sharing};
    use ito_ports::{checkpoint::CheckpointDriver, store::StoreEpoch};
    let t = installed();
    let b = t.binding;
    let h = &t.host;
    let d = Observer::new(&t);
    let worker = h.checkpoints(&d);
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    let inactive = t.snapshot();
    let wrong = Observer::changed_format(&t);
    let incompatible = h.checkpoints(&wrong);
    assert_eq!(
        incompatible.configure_sharing(b, Disabled),
        Err(WorkerError::IncompatibleCheckpoint(h.session))
    );
    assert_eq!(
        incompatible.drive_sharing(b),
        Err(WorkerError::IncompatibleCheckpoint(h.session))
    );
    assert!(wrong.sharing.sends.borrow().is_empty());
    let foreign = ito_ports::store::History {
        epoch: StoreEpoch::new(h.history.epoch.get() + 1).expect("foreign"),
        ..h.history
    };
    for (history, policy) in [
        (foreign, Disabled),
        (h.history, Always(SharingGoal::CONTINUOUS)),
    ] {
        let selection = choice(&[file(7)]);
        let actual = d.capture_running(h.history, b, &selection).expect("fence");
        let baseline = h.store.baseline(h.history, &inactive).expect("baseline");
        let stats = sample_capture(b, &actual, u64::MAX, baseline.as_ref()).expect("observation");
        let forged = plan_sharing(
            history,
            &inactive,
            selection,
            actual,
            ito_ports::checkpoint::MeterBaseline::Open(stats),
            policy,
        )
        .expect("plan");
        assert_eq!(
            h.store.save_sharing(h.history, forged),
            Err(StoreFailure::StalePlan)
        );
    }
    assert_eq!(inactive, t.snapshot());
    assert_eq!(events(&t), ["sharing_disable"]);
    assert_eq!(worker.sharing_policy(b), Ok(Disabled));
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_corrupt_policy_cannot_be_read_as_a_default_or_replaced_by_a_new_grant() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    let policy = Always(SharingGoal::CONTINUOUS);
    worker.configure_sharing(b, policy).expect("configured");
    let before = t.snapshot();
    let db = Connection::open(t.db.path()).expect("maintenance");
    assert!(
        db.execute("UPDATE sharing_settings SET enabled=1", [])
            .is_err()
    );
    assert!(
        db.execute(
            "INSERT OR REPLACE INTO sharing_settings SELECT * FROM sharing_settings",
            []
        )
        .is_err()
    );
    db.execute_batch(
        "DROP TRIGGER protect_sharing_setting; UPDATE sharing_settings SET policy=zeroblob(35);",
    )
    .expect("simulated page damage");
    assert_eq!(
        worker.sharing_policy(b),
        Err(WorkerError::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(t.snapshot(), before);
    assert_eq!(events(&t), ["sharing_configured"]);
    assert!(d.sharing.sends.borrow().is_empty());
    assert_eq!(t.counts(), (1, 1, 1, 1));
}
