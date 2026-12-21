//! Local closure is unconditional protection, never a durable acknowledgement.
//! Only another sealed action can reopen this binding after a failure.

use super::*;
use ito_ports::delivery::CreateEvidence;
use rusqlite::Connection;

#[test]
fn disable_closes_the_local_gate_before_the_next_fence_even_when_that_fence_fails() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("enable");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert!(d.sharing.gate.get());
    worker.configure_sharing(b, Disabled).expect("disable");
    let disabled = t.snapshot();
    assert!(!d.sharing.gate.get());
    assert_eq!(latest(&t), None);
    d.failure.set(Some(StoreFailure::Unavailable));
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    assert!(!d.sharing.gate.get());
    assert_eq!(t.snapshot(), disabled);
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(
        events(&t),
        ["sharing_configured", "sharing_enable", "sharing_configured"]
    );
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert!(!latest(&t).expect("stop").enabled());
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_reached_target_closes_locally_if_the_durable_revocation_cannot_commit() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let clock = Clock::default();
    let h = &t.host;
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    let goal = SharingGoal::any(&[SharingCondition::UploadedBytes(7)]).expect("threshold");
    worker.configure_sharing(b, Always(goal)).expect("policy");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    let granted = t.snapshot();
    let db = Connection::open(t.db.path()).expect("maintenance");
    db.execute_batch(
        "CREATE TRIGGER abort_stop BEFORE INSERT ON events WHEN NEW.kind='sharing_disable'
                        BEGIN SELECT RAISE(ABORT,'rollback'); END;",
    )
    .expect("inject failure");
    clock.set(5);
    d.sharing.uploaded.set(7);
    assert!(worker.drive_sharing(b).is_err());
    assert!(!d.sharing.gate.get());
    assert_eq!(t.snapshot(), granted);
    assert!(latest(&t).expect("previous grant").enabled());
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    db.execute_batch("DROP TRIGGER abort_stop")
        .expect("allow stop");
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(
        events(&t),
        ["sharing_configured", "sharing_enable", "sharing_disable"]
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn losing_a_reply_closes_the_gate_and_inspection_can_only_reopen_with_a_new_serial() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    d.sharing.reply.set(Some(Err(StoreFailure::OutcomeUnknown)));
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::OutcomeUnknown))
    );
    assert!(!d.sharing.gate.get());
    let old = latest(&t).expect("prior");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert!(d.sharing.gate.get());
    assert_eq!(d.sharing.inspections.get(), 1);
    assert_eq!(d.sharing.sends.borrow().len(), 2);
    assert!(latest(&t).expect("new grant").serial().get() > old.serial().get());
    assert_eq!(
        events(&t),
        ["sharing_configured", "sharing_enable", "sharing_enable"]
    );
}

#[test]
fn discovering_a_conflicting_writer_inhibits_the_previous_sender_even_before_capture() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert!(d.sharing.gate.get());
    let calls = d.calls();
    let conflict = Binding {
        id: BindingId::new(41).expect("other"),
        ..b
    };
    assert_eq!(
        t.host
            .delivery(&t.driver)
            .observe(CreateEvidence::Bound(conflict)),
        Ok(true)
    );
    let frozen = t.snapshot();
    assert!(frozen.is_frozen());
    assert!(worker.drive_sharing(b).is_err());
    assert!(!d.sharing.gate.get());
    let closed = d.sharing.inhibited.get();
    assert!(worker.configure_sharing(b, Disabled).is_err());
    assert_eq!(d.sharing.inhibited.get(), closed + 1);
    assert_eq!(d.calls(), calls);
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(t.snapshot(), frozen);
    assert_eq!(events(&t), ["sharing_configured", "sharing_enable"]);
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_committed_disable_with_failed_local_closure_retries_only_the_gate_without_new_events() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    d.sharing
        .inhibit_failure
        .set(Some(StoreFailure::Unavailable));
    assert_eq!(
        worker.configure_sharing(b, Disabled),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(worker.sharing_policy(b), Ok(Disabled));
    assert!(d.sharing.gate.get());
    let disabled = t.snapshot();
    worker
        .configure_sharing(b, Disabled)
        .expect("retry closure");
    assert!(!d.sharing.gate.get());
    assert_eq!(latest(&t), None);
    assert_eq!(disabled, t.snapshot());
    assert_eq!(
        events(&t),
        ["sharing_configured", "sharing_enable", "sharing_configured"]
    );
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(d.sharing.sends.borrow().len(), 2);
    assert_eq!(t.counts(), (1, 1, 1, 1));
}
