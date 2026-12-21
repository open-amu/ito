//! Hold the exact interval between a committed grant and its arrival at
//! the driver. A later physical pause must never be overtaken by this send.

use super::*;

fn while_unsent(t: &Trial) {
    let d = Observer::new(t);
    let other = t.host.checkpoints(&d);
    let busy = || WorkerError::Storage(StoreFailure::Busy);
    assert_eq!(other.configure_sharing(t.binding, Disabled), Err(busy()));
    assert_eq!(other.drive_sharing(t.binding), Err(busy()));
    assert!(d.sharing.sends.borrow().is_empty());
    assert_eq!(d.sharing.inspections.get(), 0);

    // The command can always be accepted, but the physical pause cannot
    // complete and resume while the old enable is still in flight.
    pause(t);
    assert_eq!(t.host.controls(&t.driver).drive(t.binding), Err(busy()));
    assert_eq!(
        t.snapshot().writers().binding_paused(t.binding),
        Some(false)
    );
}

#[test]
fn a_delayed_enable_cannot_overtake_a_policy_replacement_or_a_physical_pause() {
    let t = installed();
    let d = Observer::new(&t);
    let worker = t.host.checkpoints(&d);
    let b = t.binding;
    worker
        .configure_sharing(b, Always(SharingGoal::CONTINUOUS))
        .expect("policy");
    d.sharing.before_send.set(Some(while_unsent));
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(events(&t), ["sharing_configured", "sharing_enable"]);
    assert_eq!(d.sharing.sends.borrow().len(), 1);
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(t.host.controls(&t.driver).drive(b), Ok(Progress::Applied));
    worker
        .configure_sharing(b, Disabled)
        .expect("replace after pause");
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    let paused = t.snapshot();
    t.host
        .service
        .submit(
            t.client
                .resume(4, b.attempt.execution.task, paused.control_version()),
        )
        .expect("resume");
    assert_eq!(t.host.controls(&t.driver).drive(b), Ok(Progress::Applied));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(
        d.sharing
            .sends
            .borrow()
            .iter()
            .map(|a| a.enabled())
            .collect::<Vec<_>>(),
        [true, false, false]
    );
    assert_eq!(
        events(&t),
        [
            "sharing_configured",
            "sharing_enable",
            "sharing_configured",
            "sharing_disable",
            "sharing_disable"
        ]
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
}
