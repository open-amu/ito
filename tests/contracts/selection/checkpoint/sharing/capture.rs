//! A checkpoint and a sharing decision cannot replace each other's
//! serial, even if a periodic tick arrives inside the driver's send.

use super::*;
use ito_runtime::Periodic;

fn tick_during_send(t: &Trial) {
    let d = Observer::new(t);
    d.downloaded.set(7);
    let h = &t.host;
    let clock = Clock::default();
    clock.set(1_000);
    let other = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    let granted = t.snapshot();
    assert_eq!(h.scheduler.usage().expect("one grant").messages, 1);
    assert_eq!(
        other.periodic(t.binding),
        Ok(Periodic::Deferred(Duration::from_secs(1)))
    );
    assert_eq!(d.calls(), 0);
    assert_eq!(t.snapshot(), granted);
}

#[test]
fn a_due_tick_during_an_enable_retries_without_inhibiting_the_sender_or_replaying_the_grant() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let h = &t.host;
    let clock = Clock::default();
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("allow");
    let inhibited = d.sharing.inhibited.get();
    d.sharing.before_send.set(Some(tick_during_send));
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    let action = latest(&t).expect("grant");
    assert_eq!(action.serial().get(), 2);
    assert!(d.sharing.gate.get());
    assert_eq!(d.sharing.inhibited.get(), inhibited);
    d.downloaded.set(8);
    clock.set(1_999);
    assert_eq!(
        worker.periodic(b),
        Ok(Periodic::Deferred(Duration::from_millis(1)))
    );
    clock.set(2_000);
    let Periodic::Captured(saved) = worker.periodic(b).expect("due") else {
        panic!("binding free");
    };
    assert_eq!(saved.serial().get(), 3);
    assert_eq!(saved.stats().downloaded_bytes(), 8);
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert_eq!(latest(&t), Some(action));
    assert_eq!(d.sharing.sends.borrow().as_slice(), [action]);
    assert_eq!(d.sharing.inhibited.get(), inhibited);
    assert_eq!(events(&t), ["sharing_configured", "sharing_enable"]);
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn an_inflight_running_flush_excludes_a_sharing_send_until_the_new_sample_is_committed() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let h = &t.host;
    let clock = Clock::default();
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    clock.set(10);
    d.downloaded.set(7);
    d.intercept(|t| {
        let other = Observer::new(t);
        assert_eq!(
            t.host.checkpoints(&other).drive_sharing(t.binding),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(other.calls(), 0);
        assert_eq!(other.sharing.inhibited.get(), 0);
        assert!(other.sharing.sends.borrow().is_empty());
    });
    let Periodic::Captured(saved) = worker.periodic(b).expect("fenced") else {
        panic!("sample due");
    };
    assert_eq!(saved.serial().get(), 2);
    assert_eq!(saved.stats().downloaded_bytes(), 7);
    assert_eq!(latest(&t), None);
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_pause_flush_cannot_replace_the_serial_of_a_pending_disable() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let h = &t.host;
    let clock = Clock::default();
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    pause(&t);
    assert_eq!(t.host.controls(&t.driver).drive(b), Ok(Progress::Applied));
    d.sharing.before_send.set(Some(|t| {
        let h = &t.host;
        let other = Observer::new(t);
        let clock = Clock::default();
        clock.set(10);
        other.downloaded.set(7);
        let pause = Checkpoints::new(h.store.as_ref(), h.history, &other, &h.scheduler, &clock);
        assert_eq!(
            pause.capture(t.binding),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(other.calls(), 0);
    }));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(d.sharing.inhibited.get(), 0);
    clock.set(11);
    d.downloaded.set(7);
    let saved = worker.capture(b).expect("pause still flushes immediately");
    assert_eq!(saved.serial().get(), 2);
    assert_eq!(saved.stats().downloaded_bytes(), 7);
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_physical_pause_waits_for_a_running_flush_but_the_new_intent_rejects_its_sample() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let h = &t.host;
    let worker = h.checkpoints(&d);
    d.intercept(|t| {
        pause(t);
        assert_eq!(
            t.host.controls(&t.driver).drive(t.binding),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(
            t.snapshot().writers().binding_paused(t.binding),
            Some(false)
        );
    });
    assert_eq!(
        worker.periodic(b),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(t.snapshot().checkpoint_serial(), None);
    assert_eq!(h.controls(&t.driver).drive(b), Ok(Progress::Applied));
    let saved = worker.capture(b).expect("pause no longer blocked");
    assert_eq!(saved.serial().get(), 1);
    assert_eq!(d.calls(), 2);
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}
